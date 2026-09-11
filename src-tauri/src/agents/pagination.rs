// 会话分页读取（尾部优先）+ 解析缓存 + 超大载荷截断。
//
// 目标：打开会话的速度与文件大小解耦 —— 首次调用只解析文件尾部 ~200 条消息，
// 向上翻页按游标继续往文件头部方向取，已解析的页缓存在内存（path+mtime+size 失效）。
//
// 核心是字节窗口 + 行对齐的向后扩展扫描：
//   1. 从 `end`（文件尾或上一页游标）向前取一个字节窗口；
//   2. 窗口起点若落在某行中间（start > 0），丢弃起点前的不完整半行 —— 该半行的
//      完整内容会在更早的一页里被完整读到（更早页的 end = 本页游标 = 半行之后
//      的行边界），因此跨页既不重也不漏；
//   3. 解析窗口内的完整行，不足 limit 条就加倍窗口重扫（重复解析的成本是
//      1+2+4+…+N ≈ 2N，有界）；单行超过窗口的极端情况由 MAX_CHUNK 兜底。
//   4. 返回窗口内**全部**解析出的消息（页可能略大于 limit），游标 = 窗口对齐起点。
//
// 各 agent 复用同一套引擎，只需提供两件事：
//   - `fetch(start, len)`：本地 = File::seek + read；远程 = ssh `tail -c | head -c`；
//   - `parse(&[&str]) -> Vec<Msg>`：agent 自己 read() 里的逐行解析逻辑（重构复用，
//     不另写第二份）。

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::Mutex;

use once_cell::sync::Lazy;

use crate::types::{Msg, SessionMsgPage};

/// 每页目标消息数（前端可传，clamp 到这个范围）。
pub const PAGE_LIMIT_DEFAULT: usize = 200;
pub const PAGE_LIMIT_MIN: usize = 50;
pub const PAGE_LIMIT_MAX: usize = 1000;

/// 首次向后取的窗口大小。1MB 对 JSONL 大约是几千条记录，绝大多数会话一窗就够。
const INITIAL_CHUNK: u64 = 1 << 20;
/// 窗口上限：防止单条超长记录（如几十 MB 的 tool output 行）把窗口推到整文件。
/// 触顶后停止扩展，直接返回已有解析结果（缺失的更早消息仍可通过继续翻页拿到）。
const MAX_CHUNK: u64 = 64 << 20;

/// 单条 block 文本 / tool_input 载荷的截断阈值（256KB）。一条 50MB 的 tool output
/// 不应该原样穿过 IPC；截断发生在序列化传前端之前，并打上 `truncated` 标记。
pub const PAYLOAD_TRUNCATE_BYTES: usize = 256 * 1024;

// ============================ 解析缓存 ============================
//
// key = 缓存命名空间 + 会话路径（本地用 "agent:path"，远程用 "remote:host:agent:path"，
// 避免本地/远程同路径互相污染）。value 按 (mtime_ms, size) 指纹失效 —— 文件被
// agent 追加后指纹变化，所有页自然失效重读。
//
// 内存上界：只缓存已访问的页；每文件最多 MAX_PAGES_PER_FILE 页、近似字节数
// MAX_FILE_CACHE_BYTES（按 block 文本长度估），超限按 LRU 淘汰；文件数也有上限。
struct PageCacheEntry {
    fingerprint: (u64, u64),
    /// key = 页窗口的对齐起点字节（即该页的 cursor）；tail 页的 key = 取页时的文件长度。
    pages: HashMap<u64, Vec<Msg>>,
    /// LRU 队列：最近访问的页在队尾。
    lru: VecDeque<u64>,
    approx_bytes: usize,
}

const MAX_PAGES_PER_FILE: usize = 6;
const MAX_FILE_CACHE_BYTES: usize = 24 * 1024 * 1024;
const MAX_CACHED_FILES: usize = 64;

static PAGE_CACHE: Lazy<Mutex<Option<HashMap<String, PageCacheEntry>>>> =
    Lazy::new(|| Mutex::new(None));

fn cache_ns_path(ns: &str, path: &str) -> String {
    format!("{ns}\u{0}{path}")
}

/// 近似估算一页消息的内存占用：逐 block 累加文本 / tool_input 字节数，再加少量常数。
fn approx_page_bytes(msgs: &[Msg]) -> usize {
    let mut n = 64 * msgs.len();
    for msg in msgs {
        for block in &msg.blocks {
            n += block.text.as_deref().map_or(0, str::len);
            n += block.tool_input.as_deref().map_or(0, str::len);
            n += block.image_src.as_deref().map_or(0, str::len);
            n += block.tool_name.as_deref().map_or(0, str::len);
        }
    }
    n
}

fn cached_page_ns(ns: &str, path: &str, fingerprint: (u64, u64), page_key: u64) -> Option<Vec<Msg>> {
    let mut guard = PAGE_CACHE.lock().ok()?;
    let map = guard.as_mut()?;
    let entry = map.get_mut(&cache_ns_path(ns, path))?;
    if entry.fingerprint != fingerprint {
        // 文件变了：整个文件的页缓存作废（由调用方在 miss 后用新指纹重建）。
        return None;
    }
    let msgs = entry.pages.get(&page_key)?.clone();
    // 触碰 LRU：移到队尾。
    if let Some(pos) = entry.lru.iter().position(|k| *k == page_key) {
        if let Some(key) = entry.lru.remove(pos) {
            entry.lru.push_back(key);
        }
    }
    Some(msgs)
}

fn store_page_ns(ns: &str, path: &str, fingerprint: (u64, u64), page_key: u64, msgs: Vec<Msg>) {
    let Ok(mut guard) = PAGE_CACHE.lock() else {
        return;
    };
    let map = guard.get_or_insert_with(HashMap::new);
    let key = cache_ns_path(ns, path);
    // 文件数上限：满了先清掉其他文件的缓存（当前文件马上要写入，优先保留）。
    if !map.contains_key(&key) && map.len() >= MAX_CACHED_FILES {
        if let Some(victim) = map.keys().next().cloned() {
            map.remove(&victim);
        }
    }
    let entry = map.entry(key).or_insert_with(|| PageCacheEntry {
        fingerprint,
        pages: HashMap::new(),
        lru: VecDeque::new(),
        approx_bytes: 0,
    });
    if entry.fingerprint != fingerprint {
        // 指纹变了：清空旧页重建。
        entry.pages.clear();
        entry.lru.clear();
        entry.approx_bytes = 0;
        entry.fingerprint = fingerprint;
    }
    if !entry.pages.contains_key(&page_key) {
        // 容量上限：页数 / 近似字节超限则先淘汰最旧页。
        while entry.pages.len() >= MAX_PAGES_PER_FILE {
            let Some(evict) = entry.lru.pop_front() else { break };
            if let Some(old) = entry.pages.remove(&evict) {
                entry.approx_bytes = entry.approx_bytes.saturating_sub(approx_page_bytes(&old));
            }
        }
        let bytes = approx_page_bytes(&msgs);
        while entry.approx_bytes + bytes > MAX_FILE_CACHE_BYTES {
            let Some(evict) = entry.lru.pop_front() else { break };
            if let Some(old) = entry.pages.remove(&evict) {
                entry.approx_bytes = entry.approx_bytes.saturating_sub(approx_page_bytes(&old));
            }
        }
        entry.approx_bytes += bytes;
        entry.pages.insert(page_key, msgs);
    }
    entry.lru.retain(|k| *k != page_key);
    entry.lru.push_back(page_key);
}

// ============================ 载荷截断 ============================

/// 把超大的 block 载荷截断到 [`PAYLOAD_TRUNCATE_BYTES`]，打上 `truncated` 标记。
/// 必须在序列化传前端之前调用（命令层 / 分页缓存写入前 / watch emit 前）。
/// 按**字节**上限、但在 UTF-8 字符边界收尾，避免前端拿到半个字符。
pub fn truncate_msg_payloads(msgs: &mut [Msg]) {
    for msg in msgs {
        for block in &mut msg.blocks {
            if truncate_block_field(&mut block.text) | truncate_block_field(&mut block.tool_input) {
                block.truncated = Some(true);
            }
        }
    }
}

/// 返回 true 表示发生了截断。
fn truncate_block_field(field: &mut Option<String>) -> bool {
    let Some(text) = field.as_mut() else { return false };
    if text.len() <= PAYLOAD_TRUNCATE_BYTES {
        return false;
    }
    let mut end = PAYLOAD_TRUNCATE_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    *text = text[..end].to_string();
    // 截断提示直接附在载荷尾部，前端不渲染也不会丢信息。
    text.push_str("\n…[truncated]");
    true
}

// ============================ 文件指纹（各 agent 共用） ============================

/// 会话文件字节数（缓存指纹 + 游标校验用）。打不开时报错。
pub fn session_file_len(path: &str) -> Result<u64, String> {
    std::fs::metadata(Path::new(path)).map(|m| m.len()).map_err(|e| format!("Failed to stat session: {e}"))
}

/// 会话文件 mtime（毫秒）；取不到返回 0（与 [`crate::agents::mtime_of`] 语义一致）。
pub fn session_file_mtime(path: &str) -> u64 {
    std::fs::metadata(Path::new(path))
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ============================ 字节窗口引擎 ============================

/// 取 `[start, start+len)` 的字节。本地 = seek + read；远程 = ssh 窗口。
pub type ByteFetch<'a> = &'a dyn Fn(u64, u64) -> Result<Vec<u8>, String>;
/// 把一段**完整行**（不含行尾换行）解析成消息。agent 复用自己 read() 的逐行逻辑。
pub type LineParser<'a> = &'a mut dyn FnMut(&[&str]) -> Vec<Msg>;

/// 把窗口字节切成完整行（去掉 `\r` 尾巴与空行）。窗口必须已经行对齐
/// （起点不是半行），或从 0 开始。
fn split_complete_lines(bytes: &[u8]) -> Vec<&str> {
    let text = std::str::from_utf8(bytes).unwrap_or_else(|e| {
        // 理论上到不了：行对齐后每个行都是完整 UTF-8。兜底按 lossy 处理。
        std::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap_or("")
    });
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .filter(|line| !line.trim().is_empty())
        .collect()
}

/// 在窗口里找到行对齐起点：start == 0 时整个窗口都对齐；否则跳过第一个 `\n`
/// 之前的部分行。窗口里连一个换行都没有 → 返回 None（调用方扩窗重试）。
fn aligned_offset(bytes: &[u8], start: u64) -> Option<u64> {
    if start == 0 {
        return Some(0);
    }
    bytes
        .iter()
        .position(|&b| b == b'\n')
        .map(|i| start + i as u64 + 1)
}

/// 尾部优先分页读取（本地文件 + 缓存）—— 所有文件型 agent 的共享入口。
/// `cursor` 为 None 时读文件尾，否则从游标向文件头部方向取。`parse` 收到的行
/// **不含**跨页上下文：跨行合并状态（chunk 拼接、附件归并等）只在页窗口内生效
/// —— 与实时 tail 的增量行为一致，是分页的固有取舍。各 agent 的 trait 实现只需
/// 传自己的行解析回调；数据源不是调用参数里的 `path` 本身时（如 agy 的
/// transcript_full），先自行解析出真实文件再传入。
pub fn read_local_page<F>(
    ns: &str,
    path: &str,
    limit: usize,
    cursor: Option<&str>,
    mut parse: F,
) -> Result<SessionMsgPage, String>
where
    F: FnMut(&[&str]) -> Vec<Msg>,
{
    let p = Path::new(path);
    let meta = std::fs::metadata(p).map_err(|e| format!("Failed to stat session: {e}"))?;
    let file_len = meta.len();
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    read_page_with_cache(
        ns,
        path,
        file_len,
        mtime,
        limit,
        cursor,
        &mut parse,
        &fetch_local(path),
    )
}

/// 同 [`read_local_page`]，但允许调用方自己提供取字节闭包（远程 ssh 窗口用）。
/// `mtime` 由调用方 stat 提供；`ns` 必须含主机信息以免本地/远程同路径撞缓存。
#[allow(clippy::too_many_arguments)]
pub fn read_page_with_cache(
    ns: &str,
    path: &str,
    file_len: u64,
    mtime: u64,
    limit: usize,
    cursor: Option<&str>,
    parse: &mut dyn FnMut(&[&str]) -> Vec<Msg>,
    fetch: ByteFetch<'_>,
) -> Result<SessionMsgPage, String> {
    let end = match cursor {
        None => file_len,
        Some(c) => parse_cursor(c, file_len),
    };
    let page_key = end;
    if let Some(msgs) = cached_page_ns(ns, path, (mtime, file_len), page_key) {
        let msgs = truncate_msg_payloads_copy(msgs);
        return Ok(SessionMsgPage {
            has_older: page_key > 0,
            cursor: (page_key > 0).then(|| format_cursor(page_key)),
            messages: msgs,
        });
    }
    let page = read_page_backward(file_len, end, limit, fetch, parse)?;
    store_page_ns(ns, path, (mtime, file_len), page_key, page.messages.clone());
    Ok(SessionMsgPage {
        has_older: page.has_older,
        cursor: page.cursor,
        messages: truncate_msg_payloads_copy(page.messages),
    })
}

/// 缓存里的消息已经截断过，但历史缓存条目可能来自旧阈值；出缓存再兜一遍，幂等。
fn truncate_msg_payloads_copy(mut msgs: Vec<Msg>) -> Vec<Msg> {
    truncate_msg_payloads(&mut msgs);
    msgs
}

/// 游标编码：`bytes:<offset>`。解析失败一律回落到文件尾（宁可重读，不可给出错页）。
pub fn parse_cursor(cursor: &str, file_len: u64) -> u64 {
    cursor
        .strip_prefix("bytes:")
        .and_then(|n| n.parse::<u64>().ok())
        .map(|n| n.min(file_len))
        .unwrap_or(file_len)
}

pub fn format_cursor(offset: u64) -> String {
    format!("bytes:{offset}")
}

/// 核心引擎：从 `end` 向前做行对齐的扩展窗口扫描，直到解析出 >= limit 条消息
/// 或到达文件头。返回页内全部消息 + 指向更早数据的游标。
#[allow(unused_assignments)] // cursor 的 Some(0) 兜底初值按设计会被每条 break 路径覆盖
pub fn read_page_backward(
    file_len: u64,
    end: u64,
    limit: usize,
    fetch: ByteFetch<'_>,
    parse: &mut dyn FnMut(&[&str]) -> Vec<Msg>,
) -> Result<SessionMsgPage, String> {
    let end = end.min(file_len);
    if end == 0 || file_len == 0 {
        return Ok(SessionMsgPage::default());
    }
    let mut chunk = INITIAL_CHUNK.min(end);
    // 兜底值 0（= 到文件头）：循环内每条 break 路径都会先覆盖它。
    let mut cursor: Option<u64> = Some(0);
    let mut messages: Vec<Msg> = Vec::new();
    loop {
        let start = end.saturating_sub(chunk);
        let bytes = fetch(start, end - start)?;
        if bytes.is_empty() {
            // 取不到字节（文件在读取间隙被截断等）：按到头处理，不报错。
            cursor = Some(start);
            break;
        }
        match aligned_offset(&bytes, start) {
            None => {
                // 整个窗口都在一行里 → 扩窗；已触顶则放弃这半行，从下一个边界起算。
                if chunk >= MAX_CHUNK || chunk >= end {
                    cursor = Some(start);
                    break;
                }
                chunk = (chunk * 2).min(MAX_CHUNK);
                continue;
            }
            Some(aligned) => {
                let slice = &bytes[(aligned - start) as usize..];
                let lines = split_complete_lines(slice);
                messages = parse(&lines);
                cursor = Some(aligned);
                if messages.len() >= limit || aligned == 0 || chunk >= MAX_CHUNK {
                    break;
                }
                chunk = (chunk * 2).min(MAX_CHUNK);
            }
        }
    }
    let cursor = cursor.unwrap_or(0);
    Ok(SessionMsgPage {
        has_older: cursor > 0,
        cursor: (cursor > 0).then(|| format_cursor(cursor)),
        messages,
    })
}

/// 本地文件窗口取字节：seek + 循环 read（read_exact 在 EOF 会上抛，文件可能正被
/// agent 追加，允许短读）。
pub fn fetch_local(path: &str) -> impl Fn(u64, u64) -> Result<Vec<u8>, String> + '_ {
    move |start, len| {
        use std::io::{Read, Seek, SeekFrom};
        let mut file =
            std::fs::File::open(path).map_err(|e| format!("Failed to open session: {e}"))?;
        let file_len = file.metadata().map_err(|e| format!("stat failed: {e}"))?.len();
        let start = start.min(file_len);
        let len = len.min(file_len - start);
        file.seek(SeekFrom::Start(start))
            .map_err(|e| format!("seek failed: {e}"))?;
        let mut buf = vec![0u8; len as usize];
        let mut filled = 0usize;
        while filled < buf.len() {
            match file.read(&mut buf[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(format!("read failed: {e}")),
            }
        }
        buf.truncate(filled);
        Ok(buf)
    }
}

// ============================ 单元测试 ============================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Block;

    /// 简易 1 行 = 1 条消息的解析器（测试专用）：把 `{"n":N}` 行解析成一条 user msg。
    fn parse_simple(lines: &[&str]) -> Vec<Msg> {
        lines
            .iter()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .map(|v| Msg {
                uuid: v.get("n").and_then(|n| n.as_u64()).map(|n| n.to_string()),
                role: "user".into(),
                ..Default::default()
            })
            .collect()
    }

    /// 测试统一入口：绕开缓存直接打引擎（缓存行为在专属用例里单测）。
    fn engine_page(
        path: &str,
        limit: usize,
        cursor: Option<&str>,
        parse: &mut dyn FnMut(&[&str]) -> Vec<Msg>,
    ) -> SessionMsgPage {
        let file_len = std::fs::metadata(path).unwrap().len();
        let end = cursor.map_or(file_len, |c| parse_cursor(c, file_len));
        read_page_backward(file_len, end, limit, &fetch_local(path), parse).unwrap()
    }

    /// 生成本地测试文件：`{"n":0}\n{"n":1}\n…`（不含尾换行，模拟真实流式落盘）。
    fn write_simple_session(dir: &str, name: &str, n: usize) -> (String, Vec<String>) {
        let path = std::env::temp_dir()
            .join(format!("csv-page-{dir}-{name}-{}.jsonl", std::process::id()));
        let mut expect = Vec::with_capacity(n);
        let mut body = String::new();
        for i in 0..n {
            let line = format!("{{\"n\":{i}}}");
            expect.push(line.clone());
            body.push_str(&line);
            body.push('\n');
        }
        body.pop(); // 最后一条不带尾换行
        std::fs::write(&path, body).unwrap();
        (path.to_string_lossy().to_string(), expect)
    }

    fn msg_n(msgs: &[Msg]) -> Vec<Option<u64>> {
        msgs.iter()
            .map(|m| m.uuid.as_deref().and_then(|u| u.parse().ok()))
            .collect()
    }

    #[test]
    fn split_complete_lines_drops_empty_and_crlf() {
        let lines = split_complete_lines(b"{\"a\":1}\r\n\n{\"b\":2}\n");
        assert_eq!(lines, vec!["{\"a\":1}", "{\"b\":2}"]);
    }

    #[test]
    fn aligned_offset_skips_partial_head_line() {
        // 窗口从第 2 行中间开始：第一个 \n 之前是半行；对齐点 = 换行符之后。
        let bytes = b"AL-WAY\"S}\n{\"n\":2}\n{\"n\":3}";
        // 第一个 \n 在窗口内下标 9 → 对齐起点 = start + 9 + 1。
        assert_eq!(aligned_offset(bytes, 17), Some(17 + 10));
        assert_eq!(aligned_offset(bytes, 0), Some(0));
        // 窗口里没有任何换行 → None。
        assert_eq!(aligned_offset(b"no newline here", 5), None);
    }

    #[test]
    fn tail_page_parses_only_window_and_reports_older() {
        // 行宽 ~4KB、共 500 行（≈2MB）：1MB 首窗覆盖不了全文件，尾页必然带 has_older。
        let path = std::env::temp_dir()
            .join(format!("csv-page-tail-{}.jsonl", std::process::id()));
        let mut body = String::new();
        let n = 500;
        for i in 0..n {
            let pad = "x".repeat(3900);
            body.push_str(&format!("{{\"n\":{i},\"pad\":\"{pad}\"}}\n"));
        }
        std::fs::write(&path, &body).unwrap();
        let page = read_local_page("test", path.to_str().unwrap(), 100, None, parse_simple).unwrap();
        // 页返回窗口内**全部**消息（可略大于 limit），但一定是文件的最后一段。
        assert!(page.messages.len() >= 100, "尾页至少要凑够 limit 条");
        let first_id = msg_n(&page.messages).first().copied().flatten().unwrap();
        assert_eq!(msg_n(&page.messages).last().copied().flatten(), Some(499));
        // 页内连续、无缺口。
        assert!(msg_n(&page.messages)
            .windows(2)
            .all(|w| w[1].unwrap() == w[0].unwrap() + 1));
        assert!(page.has_older);
        let cursor = page.cursor.unwrap();
        assert!(cursor.starts_with("bytes:"));
        // 游标必须精确行对齐到页首消息所在行的起点。
        let offset = parse_cursor(&cursor, std::fs::metadata(&path).unwrap().len());
        let head = fetch_local(path.to_str().unwrap())(offset, 32).unwrap();
        assert!(
            String::from_utf8_lossy(&head).starts_with(&format!("{{\"n\":{first_id},")),
            "游标应精确对齐到页首消息所在行"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn paging_backwards_reconstructs_file_without_gap_or_overlap() {
        let (path, _expect) = write_simple_session("engine", "walk", 700);
        // 尾页 → 逐页向前 → 应恰好拼出整个文件且不重不漏。
        let mut all: Vec<Option<u64>> = Vec::new();
        let mut cursor: Option<String> = None;
        let mut pages = 0;
        loop {
            let page =
                read_local_page("test-walk", &path, 150, cursor.as_deref(), parse_simple).unwrap();
            all.extend(msg_n(&page.messages));
            pages += 1;
            if !page.has_older {
                assert!(page.cursor.is_none());
                break;
            }
            cursor = page.cursor;
            assert!(pages < 20, "翻页应在有限步内收敛");
        }
        // 无重叠：all 里相邻元素严格 +1。
        for w in all.windows(2) {
            let (a, b) = (w[0].unwrap(), w[1].unwrap());
            assert_eq!(b, a + 1, "翻页结果出现重叠或缺口");
        }
        assert_eq!(all.first().copied().flatten(), Some(0));
        assert_eq!(all.last().copied().flatten(), Some(699));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn partial_line_at_window_head_is_completed_by_older_page() {
        // 构造一个大文件，让 1MB 窗口起点落在某行中间：
        // 行宽固定 512B 左右，窗口起点 chunk=1MB 不在行边界 → 半行必须被丢弃，
        // 且更早一页能拿到完整的那一行（无缺口）。
        let path = std::env::temp_dir()
            .join(format!("csv-page-align-{}.jsonl", std::process::id()));
        let mut body = String::new();
        let n = 4000;
        for i in 0..n {
            let pad = "x".repeat(480);
            body.push_str(&format!("{{\"n\":{i},\"pad\":\"{pad}\"}}\n"));
        }
        std::fs::write(&path, &body).unwrap();
        let parse_pad = |lines: &[&str]| -> Vec<Msg> {
            lines
                .iter()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .map(|v| Msg {
                    uuid: v.get("n").and_then(|n| n.as_u64()).map(|n| n.to_string()),
                    role: "user".into(),
                    ..Default::default()
                })
                .collect()
        };
        let page1 = read_local_page("test-align", path.to_str().unwrap(), 100, None, parse_pad)
            .unwrap();
        assert!(page1.has_older);
        let page2 = read_local_page(
            "test-align",
            path.to_str().unwrap(),
            100,
            page1.cursor.as_deref(),
            parse_pad,
        )
        .unwrap();
        // 页边界无重叠：page2 的最后一条 < page1 的第一条。
        let last2 = msg_n(&page2.messages).last().copied().flatten().unwrap();
        let first1 = msg_n(&page1.messages).first().copied().flatten().unwrap();
        assert!(last2 < first1, "页间出现重叠: {last2} >= {first1}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn small_file_returns_everything_and_no_older() {
        let (path, _expect) = write_simple_session("engine", "small", 7);
        let page = read_local_page("test", &path, 200, None, parse_simple).unwrap();
        assert_eq!(page.messages.len(), 7);
        assert!(!page.has_older);
        assert!(page.cursor.is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn invalid_cursor_falls_back_to_tail() {
        let (path, _expect) = write_simple_session("engine", "cursor", 10);
        let page = read_local_page("test", &path, 200, Some("bytes:garbage"), parse_simple)
            .unwrap();
        assert_eq!(page.messages.len(), 10);
        assert!(!page.has_older);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn truncation_caps_payload_and_marks_block() {
        // 小载荷不动。
        let mut msgs = vec![Msg {
            role: "user".into(),
            blocks: vec![Block {
                kind: "tool_result".into(),
                text: Some("A".repeat(1024)),
                tool_input: Some("中".repeat(1024)),
                ..Default::default()
            }],
            ..Default::default()
        }];
        truncate_msg_payloads(&mut msgs);
        assert!(msgs[0].blocks[0].truncated.is_none());
        // 超阈值 → 截断 + 标记。
        msgs[0].blocks[0].text = Some("A".repeat(PAYLOAD_TRUNCATE_BYTES + 4096));
        msgs[0].blocks[0].tool_input = Some("中".repeat(PAYLOAD_TRUNCATE_BYTES + 4096));
        truncate_msg_payloads(&mut msgs);
        let text = msgs[0].blocks[0].text.as_deref().unwrap();
        let input = msgs[0].blocks[0].tool_input.as_deref().unwrap();
        assert!(text.len() <= PAYLOAD_TRUNCATE_BYTES + "\n…[truncated]".len());
        assert!(text.ends_with("…[truncated]"));
        assert!(input.ends_with("…[truncated]"));
        assert_eq!(msgs[0].blocks[0].truncated, Some(true));
        // UTF-8 安全：截断点必须是字符边界。
        assert!(std::str::from_utf8(input.as_bytes()).is_ok());
    }

    #[test]
    fn page_cache_is_fingerprint_scoped_and_lru_capped() {
        let ns = "test-cache";
        let path = "/tmp/does-not-matter.jsonl";
        let mk = |n: u64| Msg {
            uuid: Some(n.to_string()),
            role: "user".into(),
            ..Default::default()
        };
        // 命中前无缓存。
        assert!(cached_page_ns(ns, path, (1, 100), 100).is_none());
        store_page_ns(ns, path, (1, 100), 100, vec![mk(1)]);
        assert_eq!(cached_page_ns(ns, path, (1, 100), 100).unwrap()[0].uuid, Some("1".into()));
        // mtime 变了 → 全部失效。
        assert!(cached_page_ns(ns, path, (2, 100), 100).is_none());
        store_page_ns(ns, path, (2, 100), 100, vec![mk(2)]);
        assert_eq!(cached_page_ns(ns, path, (2, 100), 100).unwrap()[0].uuid, Some("2".into()));
        // 塞满页数上限 → 最早的页被淘汰，最新页仍在。
        for i in 0..(MAX_PAGES_PER_FILE as u64 + 4) {
            store_page_ns(ns, path, (2, 100), 1000 + i, vec![mk(1000 + i)]);
        }
        assert!(cached_page_ns(ns, path, (2, 100), 1000).is_none());
        assert!(cached_page_ns(ns, path, (2, 100), 1000 + MAX_PAGES_PER_FILE as u64 + 3)
            .is_some());
    }

    #[test]
    fn read_page_backward_handles_empty_and_zero_end() {
        let fetch = |_s: u64, _l: u64| -> Result<Vec<u8>, String> { Ok(Vec::new()) };
        let mut parse = parse_simple;
        let page = read_page_backward(100, 0, 10, &fetch, &mut parse).unwrap();
        assert!(page.messages.is_empty());
        assert!(!page.has_older);
        let page = read_page_backward(0, 0, 10, &fetch, &mut parse).unwrap();
        assert!(page.messages.is_empty());
    }
}
