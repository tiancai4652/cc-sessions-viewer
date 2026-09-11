// opencode 会话源：~/.local/share/opencode/opencode.db —— 单个 SQLite 库，
// **不是** per-session JSONL 文件。这是与其它 agent 的本质差异。
//
// 库结构（opencode 1.17.x）：
//   project  : id(sha1) / worktree(项目目录) / vcs / time_*
//   session  : id("ses_…"，含下划线) / project_id / parent_id(子 agent 会话) / slug /
//              title / directory / model(JSON) / tokens_* 5 列 / cost(美元) /
//              time_created / time_updated / time_archived(内建归档)
//   message  : id("msg_…") / session_id / time_created / data(JSON 信封：role /
//              modelID / providerID / tokens{input,output,reasoning,cache{read,write}} /
//              cost / time{created,completed})
//   part     : id("prt_…") / message_id / session_id / time_created / data(JSON 正文：
//              type ∈ text|reasoning|tool|file|step-start|step-finish|…)
//
// 约定：
//   - `SessionMeta.path` 用虚拟路径 `opencode://<session_id>`（没有 per-session 文件）。
//     所有以 path 为入参的 trait 方法都先解析出 session id 再查库。
//   - 一律只读连接（SQLITE_OPEN_READ_ONLY + busy_timeout）—— opencode TUI 正在写
//     WAL 时并发读是安全的。**唯一写操作是 rename_session**（UPDATE session.title），
//     单独走读写连接。
//   - 子 agent 会话（parent_id 非空）不进会话列表；但它们是实打实的 API 调用，
//     统计通过 discover_stats_sessions / discover_session_companions 纳入。
//   - session.time_archived 映射到现有「显示归档」开关（include_codex_archived）。
//   - opencode 可挂任意 provider / 模型（deepseek、openrouter…），价目表推不出成本，
//     所以统计（read_turns）逐条 assistant message 取库里记录的真实 modelID + cost。
//   - 上游正在做消息存储迁移（空的 session_message 新表）——查询保持防御性，
//     解析失败跳过该行而不是拖垮整个列表。

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::types::{Value as SqlValue, ValueRef};
use rusqlite::{params, params_from_iter, Connection, OpenFlags};
use serde_json::Value;

use super::SessionSource;
use crate::agent_command::AgentCommand;
use crate::stats::shell::{extract_first_command, extract_mcp_server};
use crate::stats::types::{CallRecord, Turn};
use crate::types::{
    Block, Msg, ProjectInfo, SessionMeta, SessionMsgPage, SessionPage, UsageSummary,
};
use crate::util::{
    format_iso8601_utc, home, mtime_millis, now_millis, parse_unified_diff, text_block,
    validate_rename_name,
};

pub struct OpencodeSource;

const VPATH_PREFIX: &str = "opencode://";

/// opencode 的"全局"项目：只为 git 仓库建 project 行，非 git 目录启动的会话
/// 全部挂在 id=`global`（worktree="/"）的项目下，真实 cwd 只记录在
/// `session.directory`。若不拆分，这些目录在侧栏永远不出现（本机/远程新开
/// 文件夹 + 终端 AI 是最常见触发场景）。
pub(crate) const GLOBAL_PROJECT_ID: &str = "global";

/// 按目录拆分 `global` 会话的伪项目 key 前缀（dirName = `global:<目录>`）。
pub(crate) const GLOBAL_DIR_PREFIX: &str = "global:";

/// `global:<dir>` → `dir`。
pub(crate) fn global_dir_of(project_key: &str) -> Option<&str> {
    project_key.strip_prefix(GLOBAL_DIR_PREFIX)
}

// ── 路径 / 连接 ──

fn data_dir() -> PathBuf {
    // opencode 走 xdg-basedir：优先 XDG_DATA_HOME，缺省 ~/.local/share（macOS 同样）。
    if let Ok(x) = std::env::var("XDG_DATA_HOME") {
        if !x.is_empty() {
            return PathBuf::from(x).join("opencode");
        }
    }
    home().join(".local").join("share").join("opencode")
}

fn db_path() -> PathBuf {
    data_dir().join("opencode.db")
}

pub fn is_virtual_path(path: &str) -> bool {
    path.starts_with(VPATH_PREFIX)
}

fn vpath(id: &str) -> String {
    format!("{VPATH_PREFIX}{id}")
}

pub(crate) fn session_id_of(path: &str) -> Result<&str, String> {
    path.strip_prefix(VPATH_PREFIX)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Not an opencode session path: {path}"))
}

/// 单会话最近活动时间（毫秒 epoch）—— `session.time_updated`，任何 turn 落库
/// / 改标题都会 bump。关注状态兜底轮询用（库型源没有文件 mtime 可依赖）。
/// 会话不存在 / 库打不开（含远程）→ None。
pub(crate) fn session_time_updated(path: &str) -> Option<u64> {
    let sid = session_id_of(path).ok()?;
    let conn = open_db().ok()?;
    let v: i64 = conn
        .query_row(
            "SELECT time_updated FROM session WHERE id = ?1",
            params![sid],
            |r| r.get(0),
        )
        .ok()?;
    Some(v.max(0) as u64)
}

fn db_err(e: rusqlite::Error) -> String {
    format!("opencode db error: {e}")
}

fn open_db() -> Result<Connection, String> {
    let p = db_path();
    if !p.is_file() {
        return Err("opencode database not found — run opencode at least once".to_string());
    }
    let conn = Connection::open_with_flags(
        &p,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("Cannot open opencode database: {e}"))?;
    let _ = conn.busy_timeout(Duration::from_millis(2000));
    Ok(conn)
}

/// 读写连接 —— **仅 rename_session 使用**。不带 CREATE：库不存在直接报错。
fn open_db_rw() -> Result<Connection, String> {
    let p = db_path();
    if !p.is_file() {
        return Err("opencode database not found".to_string());
    }
    let conn = Connection::open_with_flags(
        &p,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("Cannot open opencode database: {e}"))?;
    let _ = conn.busy_timeout(Duration::from_millis(2000));
    Ok(conn)
}

// ── 共享 SQL 片段 ──

/// 会话行 → SessionMeta 用的统一列清单（表别名固定为 s）。
/// message_count 只数用户消息（与 agy 的 USER_INPUT 口径一致）；
/// size 用 part 数据长度近似（没有文件可 stat）。
/// 每列带 `AS` 别名：本地 `row_to_meta` 按位置取，远程 sqlite3 `-json` 按键取。
pub(crate) const SESSION_COLS: &str = "s.id AS id, s.slug AS slug, s.title AS title, s.directory AS directory, \
     s.time_created AS time_created, s.time_updated AS time_updated, s.time_archived AS time_archived, \
     (SELECT COUNT(*) FROM message m WHERE m.session_id = s.id AND json_extract(m.data, '$.role') = 'user') AS message_count, \
     (SELECT COALESCE(SUM(LENGTH(p2.data)), 0) FROM part p2 WHERE p2.session_id = s.id) AS size";

/// list_projects 的远程/本地共用 SQL（无参数；`(1 OR` 由远程按需替换归档开关）。
/// 计数含"收养"的 global 同目录会话（与 list_sessions 的 total 口径一致）。
pub(crate) const LIST_PROJECTS_SQL: &str = "SELECT p.id AS id, p.worktree AS worktree, \
     COUNT(s.id) + (SELECT COUNT(*) FROM session g \
        WHERE g.project_id = 'global' AND g.directory = p.worktree \
          AND g.parent_id IS NULL AND (1 OR g.time_archived IS NULL)) AS session_count, \
     COALESCE(MAX(s.time_updated), p.time_updated) AS last_modified \
     FROM project p \
     LEFT JOIN session s \
       ON s.project_id = p.id \
      AND s.parent_id IS NULL \
      AND (1 OR s.time_archived IS NULL) \
     GROUP BY p.id";

/// 读会话所需的 message / part 行查询（base，无 WHERE —— 调用方按参数追加）。
pub(crate) const READ_MESSAGES_SQL_BASE: &str =
    "SELECT id, data, time_created FROM message";
pub(crate) const READ_PARTS_SQL_BASE: &str =
    "SELECT message_id, data FROM part";

/// 单会话用量查询（base，无 WHERE —— 调用方按参数追加）。
pub(crate) const USAGE_SQL_BASE: &str = "SELECT tokens_input, tokens_output, tokens_reasoning, tokens_cache_read, tokens_cache_write \
     FROM session";

/// 末尾上下文用量查询（base，无 WHERE —— 调用方按参数追加）。
pub(crate) const CONTEXT_USAGE_SQL_BASE: &str = "SELECT data FROM message";

/// 最后一条用户消息文本查询（base，无 WHERE —— 调用方按参数追加）。
pub(crate) const LAST_USER_TEXT_SQL_BASE: &str = "SELECT p.data FROM part p \
     JOIN message m ON p.message_id = m.id";

/// 从一组列值构造 SessionMeta —— 本地（rusqlite row）与远程（sqlite3 结果）共用。
pub(crate) fn session_meta_from_cols(
    id: String,
    slug: String,
    title: String,
    dir: String,
    created: i64,
    updated: i64,
    archived: Option<i64>,
    msg_count: i64,
    size: i64,
) -> SessionMeta {
    SessionMeta {
        path: vpath(&id),
        file_name: id.clone(),
        id,
        title: if title.trim().is_empty() { slug } else { title },
        cwd: Some(dir),
        created: ms_to_iso(created),
        modified: updated.max(0) as u64,
        size: size.max(0) as u64,
        message_count: msg_count.max(0) as usize,
        pi_branch_count: None,
        pi_entry_count: None,
        codex_app_list_rank: None,
        codex_app_list_scanned: 0,
        codex_app_first_page_size: 0,
        codex_app_first_page_position: 0,
        codex_internal: false,
        codex_archived: archived.is_some(),
    }
}

fn row_to_meta(r: &rusqlite::Row<'_>) -> rusqlite::Result<SessionMeta> {
    Ok(session_meta_from_cols(
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
        r.get(8)?,
    ))
}

fn ms_to_iso(ms: i64) -> Option<String> {
    if ms <= 0 {
        return None;
    }
    Some(format_iso8601_utc(ms / 1000, (ms % 1000) as u32))
}

// ── token / usage 映射 ──

/// message 信封里的 tokens{} → UsageSummary。字段缺失记 0。
pub(crate) fn usage_from_tokens(t: &Value) -> UsageSummary {
    let g = |k: &str| t.get(k).and_then(Value::as_u64).unwrap_or(0);
    let gc = |k: &str| {
        t.get("cache")
            .and_then(|c| c.get(k))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    UsageSummary {
        input_tokens: g("input"),
        output_tokens: g("output"),
        reasoning_output_tokens: g("reasoning"),
        cache_read_input_tokens: gc("read"),
        cache_creation_input_tokens: gc("write"),
        cache_creation_1h_input_tokens: 0,
        total: 0,
    }
    .finalize()
}

// ── opencode DB trash dump ──

const TARGET_SESSIONS_CTE: &str = "WITH RECURSIVE target(id) AS (\
    SELECT id FROM session WHERE id = ?1 \
    UNION ALL \
    SELECT s.id FROM session s JOIN target t ON s.parent_id = t.id\
)";

fn sql_value_to_json(v: ValueRef<'_>) -> Value {
    match v {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::from(i),
        ValueRef::Real(f) => Value::from(f),
        ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).to_string()),
        ValueRef::Blob(b) => Value::String(String::from_utf8_lossy(b).to_string()),
    }
}

fn json_to_sql_value(v: &Value) -> SqlValue {
    match v {
        Value::Null => SqlValue::Null,
        Value::Bool(b) => SqlValue::Integer(if *b { 1 } else { 0 }),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                SqlValue::Integer(i)
            } else if let Some(u) = n.as_u64().and_then(|u| i64::try_from(u).ok()) {
                SqlValue::Integer(u)
            } else {
                SqlValue::Real(n.as_f64().unwrap_or(0.0))
            }
        }
        Value::String(s) => SqlValue::Text(s.clone()),
        Value::Array(_) | Value::Object(_) => SqlValue::Text(v.to_string()),
    }
}

fn query_json_rows(
    conn: &Connection,
    sql: &str,
    args: impl rusqlite::Params,
) -> Result<Vec<Value>, String> {
    let mut stmt = conn.prepare(sql).map_err(db_err)?;
    let names: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
    let mut rows = stmt.query(args).map_err(db_err)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(db_err)? {
        let mut obj = serde_json::Map::new();
        for (i, name) in names.iter().enumerate() {
            obj.insert(
                name.clone(),
                sql_value_to_json(row.get_ref(i).map_err(db_err)?),
            );
        }
        out.push(Value::Object(obj));
    }
    Ok(out)
}

fn write_jsonl_line(w: &mut impl Write, v: &Value) -> Result<(), String> {
    serde_json::to_writer(&mut *w, v).map_err(|e| format!("Failed to write opencode dump: {e}"))?;
    w.write_all(b"\n")
        .map_err(|e| format!("Failed to write opencode dump: {e}"))
}

fn dump_session(conn: &Connection, sid: &str, dest: &Path) -> Result<(), String> {
    let projects = query_json_rows(
        conn,
        &format!(
            "{TARGET_SESSIONS_CTE} \
             SELECT DISTINCT p.* FROM project p \
             JOIN session s ON s.project_id = p.id \
             WHERE s.id IN (SELECT id FROM target) \
             ORDER BY p.id"
        ),
        params![sid],
    )?;
    let sessions = query_json_rows(
        conn,
        &format!(
            "{TARGET_SESSIONS_CTE} \
             SELECT s.* FROM session s \
             WHERE s.id IN (SELECT id FROM target) \
             ORDER BY CASE WHEN s.id = ?1 THEN 0 ELSE 1 END, s.time_created, s.id"
        ),
        params![sid],
    )?;
    if sessions.is_empty() {
        return Err("Session not found in opencode database".to_string());
    }
    let messages = query_json_rows(
        conn,
        &format!(
            "{TARGET_SESSIONS_CTE} \
             SELECT m.* FROM message m \
             WHERE m.session_id IN (SELECT id FROM target) \
             ORDER BY m.session_id, m.time_created, m.id"
        ),
        params![sid],
    )?;
    let parts = query_json_rows(
        conn,
        &format!(
            "{TARGET_SESSIONS_CTE} \
             SELECT p.* FROM part p \
             WHERE p.session_id IN (SELECT id FROM target) \
             ORDER BY p.session_id, p.time_created, p.id"
        ),
        params![sid],
    )?;

    let mut f =
        fs::File::create(dest).map_err(|e| format!("Failed to create opencode trash dump: {e}"))?;
    write_jsonl_line(
        &mut f,
        &serde_json::json!({
            "kind": "opencode-session",
            "version": 1,
            "session": sessions[0],
        }),
    )?;
    for row in projects {
        write_jsonl_line(
            &mut f,
            &serde_json::json!({ "kind": "opencode-project-row", "row": row }),
        )?;
    }
    for row in sessions {
        write_jsonl_line(
            &mut f,
            &serde_json::json!({ "kind": "opencode-session-row", "row": row }),
        )?;
    }
    for row in messages {
        write_jsonl_line(
            &mut f,
            &serde_json::json!({ "kind": "opencode-message-row", "row": row }),
        )?;
    }
    for row in parts {
        write_jsonl_line(
            &mut f,
            &serde_json::json!({ "kind": "opencode-part-row", "row": row }),
        )?;
    }
    Ok(())
}

fn delete_session_rows(conn: &Connection, sid: &str) -> Result<(), String> {
    conn.execute(
        &format!(
            "{TARGET_SESSIONS_CTE} \
             DELETE FROM part WHERE session_id IN (SELECT id FROM target)"
        ),
        params![sid],
    )
    .map_err(db_err)?;
    conn.execute(
        &format!(
            "{TARGET_SESSIONS_CTE} \
             DELETE FROM message WHERE session_id IN (SELECT id FROM target)"
        ),
        params![sid],
    )
    .map_err(db_err)?;
    let n = conn
        .execute(
            &format!(
                "{TARGET_SESSIONS_CTE} \
                 DELETE FROM session WHERE id IN (SELECT id FROM target)"
            ),
            params![sid],
        )
        .map_err(db_err)?;
    if n == 0 {
        return Err("Session not found in opencode database".to_string());
    }
    Ok(())
}

fn soft_delete_impl(conn: &mut Connection, sid: &str, dest: &Path) -> Result<(), String> {
    let tx = conn.transaction().map_err(db_err)?;
    dump_session(&tx, sid, dest)?;
    if let Err(e) = delete_session_rows(&tx, sid) {
        let _ = fs::remove_file(dest);
        return Err(e);
    }
    if let Err(e) = tx.commit().map_err(db_err) {
        let _ = fs::remove_file(dest);
        return Err(e);
    }
    Ok(())
}

pub fn soft_delete_to_trash(path: &str, dest: &Path) -> Result<(), String> {
    let sid = session_id_of(path)?.to_string();
    let mut conn = open_db_rw()?;
    soft_delete_impl(&mut conn, &sid, dest)
}

fn row_object(v: &Value) -> Result<&serde_json::Map<String, Value>, String> {
    v.get("row")
        .and_then(Value::as_object)
        .ok_or_else(|| "Corrupted opencode trash dump: missing row".to_string())
}

fn insert_json_row(
    conn: &Connection,
    table: &str,
    row: &serde_json::Map<String, Value>,
    or_ignore: bool,
) -> Result<(), String> {
    if row.is_empty() {
        return Ok(());
    }
    let cols: Vec<&String> = row.keys().collect();
    let placeholders = std::iter::repeat_n("?", cols.len())
        .collect::<Vec<_>>()
        .join(", ");
    let verb = if or_ignore {
        "INSERT OR IGNORE"
    } else {
        "INSERT"
    };
    let sql = format!(
        "{verb} INTO {table} ({}) VALUES ({placeholders})",
        cols.iter()
            .map(|c| format!("\"{}\"", c.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let values: Vec<SqlValue> = cols.iter().map(|c| json_to_sql_value(&row[*c])).collect();
    conn.execute(&sql, params_from_iter(values))
        .map_err(db_err)?;
    Ok(())
}

fn restore_impl(conn: &mut Connection, dump: &Path) -> Result<(), String> {
    let f = fs::File::open(dump).map_err(|e| format!("Failed to read opencode trash dump: {e}"))?;
    let mut projects = Vec::new();
    let mut sessions = Vec::new();
    let mut messages = Vec::new();
    let mut parts = Vec::new();
    for line in std::io::BufReader::new(f).lines() {
        let line = line.map_err(|e| format!("Failed to read opencode trash dump: {e}"))?;
        if line.trim().is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(&line)
            .map_err(|e| format!("Corrupted opencode trash dump: {e}"))?;
        match v.get("kind").and_then(Value::as_str).unwrap_or("") {
            "opencode-project-row" => projects.push(v),
            "opencode-session-row" => sessions.push(v),
            "opencode-message-row" => messages.push(v),
            "opencode-part-row" => parts.push(v),
            _ => {}
        }
    }
    if sessions.is_empty() {
        return Err("Corrupted opencode trash dump: missing session rows".to_string());
    }

    let tx = conn.transaction().map_err(db_err)?;
    for v in projects {
        insert_json_row(&tx, "project", row_object(&v)?, true)?;
    }
    for v in sessions {
        insert_json_row(&tx, "session", row_object(&v)?, false)?;
    }
    for v in messages {
        insert_json_row(&tx, "message", row_object(&v)?, false)?;
    }
    for v in parts {
        insert_json_row(&tx, "part", row_object(&v)?, false)?;
    }
    tx.commit().map_err(db_err)
}

pub fn restore_from_trash(dump: &Path) -> Result<(), String> {
    let mut conn = open_db_rw()?;
    restore_impl(&mut conn, dump)
}

// ── part → Block 映射 ──

fn file_part_image_src(p: &Value) -> Option<String> {
    let mime = p.get("mime").and_then(Value::as_str)?;
    if !mime.starts_with("image/") {
        return None;
    }
    let url = p.get("url").and_then(Value::as_str)?;
    if url.starts_with("data:") || url.starts_with("http") {
        Some(url.to_string())
    } else {
        None
    }
}

static IMAGE_LABEL_RE: once_cell::sync::Lazy<regex_lite::Regex> =
    once_cell::sync::Lazy::new(|| regex_lite::Regex::new(r"^\[Image \d+\]$").unwrap());

fn file_part_inline_placeholder(p: &Value) -> Option<String> {
    let label = p
        .pointer("/source/text/value")
        .and_then(Value::as_str)?
        .trim();
    IMAGE_LABEL_RE.is_match(label).then(|| label.to_string())
}

fn part_into_blocks(p: &Value, out: &mut Vec<Block>) {
    match p.get("type").and_then(Value::as_str).unwrap_or("") {
        "text" => {
            if let Some(t) = p.get("text").and_then(Value::as_str) {
                // `[Image N]` 是图片与上下文的语义锚点，缩略图已经独立渲染也不能删掉。
                if !t.trim().is_empty() {
                    out.push(text_block("text", t));
                }
            }
        }
        "reasoning" => {
            if let Some(t) = p.get("text").and_then(Value::as_str) {
                if !t.trim().is_empty() {
                    out.push(text_block("thinking", t));
                }
            }
        }
        "tool" => {
            let tool = p
                .get("tool")
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_string();
            let call_id = p.get("callID").and_then(Value::as_str).map(str::to_string);
            let state = p.get("state").cloned().unwrap_or(Value::Null);

            let input = state
                .get("input")
                .filter(|v| !v.is_null())
                .filter(|v| v.as_object().map(|o| !o.is_empty()).unwrap_or(true));
            out.push(Block {
                kind: "tool_use".into(),
                tool_name: Some(tool.clone()),
                tool_input: input.map(|v| serde_json::to_string_pretty(v).unwrap_or_default()),
                tool_id: call_id.clone(),
                ..Default::default()
            });

            // 结果块：completed → output；error → error 文本。running/pending（历史会话
            // 里的中断残留）不出结果块。edit 类工具把 unified diff 放在 metadata.diff。
            let status = state.get("status").and_then(Value::as_str).unwrap_or("");
            let file_path = state
                .pointer("/input/filePath")
                .and_then(Value::as_str)
                .map(str::to_string);
            let diff = state
                .pointer("/metadata/diff")
                .and_then(Value::as_str)
                .map(parse_unified_diff)
                .filter(|h| !h.is_empty());
            let (text, is_error) = match status {
                "completed" => (
                    state
                        .get("output")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    false,
                ),
                "error" => (
                    state
                        .get("error")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .or(Some("(error)".to_string())),
                    true,
                ),
                _ => (None, false),
            };
            let result_text = if diff.is_some() {
                None
            } else {
                text.map(|t| truncate_tool_output(&t))
            };
            let has_text = result_text
                .as_deref()
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false);
            if has_text || diff.is_some() || is_error {
                out.push(Block {
                    kind: "tool_result".into(),
                    tool_name: Some(tool),
                    tool_id: call_id,
                    text: result_text,
                    is_error,
                    file_path,
                    diff,
                    ..Default::default()
                });
            }
        }
        "file" => {
            if let Some(src) = file_part_image_src(p) {
                out.push(Block {
                    kind: "image".into(),
                    image_src: Some(src),
                    // 截图 file part 会在 source.text.value 留下 `[Image N]` 标签。
                    // 保留它以让前端显示贴图角标，并和正文中的原始标签对应。
                    inline_placeholder: file_part_inline_placeholder(p),
                    ..Default::default()
                });
            } else if let Some(name) = p.get("filename").and_then(Value::as_str) {
                out.push(Block {
                    kind: "file".into(),
                    file_path: Some(name.to_string()),
                    ..Default::default()
                });
            }
        }
        // step-start / step-finish / patch / snapshot 等对渲染无意义
        _ => {}
    }
}

const MAX_TOOL_OUTPUT_LINES: usize = 30;

fn truncate_tool_output(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= MAX_TOOL_OUTPUT_LINES {
        return text.to_string();
    }
    let mut out: Vec<&str> = lines[..MAX_TOOL_OUTPUT_LINES].to_vec();
    out.push("");
    let msg = format!("… ({} more lines)", lines.len() - MAX_TOOL_OUTPUT_LINES);
    let combined = out.join("\n");
    format!("{combined}\n{msg}")
}

// ── 库读取 ──

/// 一个会话的所有 part，按 message_id 分组、组内时间序。
fn load_parts(conn: &Connection, sid: &str) -> Result<HashMap<String, Vec<Value>>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT message_id, data FROM part WHERE session_id = ?1 ORDER BY time_created, id",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![sid], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(db_err)?;
    let mut map: HashMap<String, Vec<Value>> = HashMap::new();
    for row in rows {
        let (mid, data) = row.map_err(db_err)?;
        if let Ok(v) = serde_json::from_str::<Value>(&data) {
            map.entry(mid).or_default().push(v);
        }
    }
    Ok(map)
}

/// (message_id, 信封 JSON, time_created 列) 按时间序。
fn load_messages(conn: &Connection, sid: &str) -> Result<Vec<(String, Value, i64)>, String> {
    let mut stmt = conn
        .prepare("SELECT id, data, time_created FROM message WHERE session_id = ?1 ORDER BY time_created, id")
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![sid], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .map_err(db_err)?;
    let mut out = Vec::new();
    for row in rows {
        let (mid, data, t) = row.map_err(db_err)?;
        let env = serde_json::from_str::<Value>(&data).unwrap_or(Value::Null);
        out.push((mid, env, t));
    }
    Ok(out)
}

/// `<system-reminder>` 开头的 text part 是 opencode IDE 自动注入的系统上下文
/// （如"用户打开了某文件"），不是用户手敲的——拆成独立的系统 Msg。
pub(crate) fn is_injected_context_text(text: &str) -> bool {
    let t = text.trim_start();
    (t.len() > 500 && t.starts_with("# ")) || t.starts_with("Called the Read tool")
}

pub(crate) fn is_system_text(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with("<system-reminder>") || t.starts_with("<system_reminder>")
}

/// opencode 把 skill/context 文件整段注入到 user message 里：只有一个 text block，
/// 内容以 markdown 标题 `# ` 开头，且长度超过 500 字符——不是用户手打的。
fn is_injected_context(blocks: &[Block]) -> bool {
    if blocks.len() != 1 {
        return false;
    }
    let b = &blocks[0];
    if b.kind != "text" {
        return false;
    }
    let text = match &b.text {
        Some(t) => t,
        None => return false,
    };
    text.len() > 500 && text.trim_start().starts_with("# ")
}

/// opencode 的 `@file` 引用会把 Read tool 的完整输出注入到 user message 文本里：
///   Called the Read tool with the following input: {"filePath":"..."}
///   <path>...</path>
///   <type>file</type>
///   <content>
///   ... full file content ...
///   </content>
/// 或者图片版：
///   Called the Read tool with the following input: {"filePath":"..."}
///   Image read successfully
///
/// 从 text 中剥离这些注入内容，返回清理后的文本和提取到的文件路径。
fn strip_read_tool_injections(text: &str) -> (String, Vec<String>) {
    let mut paths: Vec<String> = Vec::new();
    let mut result = text.to_string();

    // 模式1: "Called the Read tool ..." → </content> 或 "Image read successfully"
    while let Some(start) = result.find("Called the Read tool with the following input:") {
        let after = &result[start..];
        if let Some(fp) = extract_json_file_path(after) {
            paths.push(fp);
        }
        let end = if let Some(ce) = after.find("</content>") {
            start + ce + "</content>".len()
        } else if let Some(ie) = after.find("Image read successfully") {
            start + ie + "Image read successfully".len()
        } else {
            start + after.find('\n').unwrap_or(after.len())
        };
        result = format!("{}{}", &result[..start], &result[end..]);
    }

    // 模式2: 裸 <path>...</path> ... <content>...</content> 块
    while let Some(ps) = result.find("<path>") {
        let after = &result[ps..];
        let pe = match after.find("</path>") {
            Some(i) => i + "</path>".len(),
            None => break,
        };
        let path = after["<path>".len()..pe - "</path>".len()]
            .trim()
            .to_string();
        if !path.is_empty() {
            paths.push(path);
        }
        let end = if let Some(ce) = after.find("</content>") {
            ps + ce + "</content>".len()
        } else {
            ps + pe
        };
        result = format!("{}{}", &result[..ps], &result[end..]);
    }

    // 清理残留文本
    while let Some(i) = result.find("[file] ") {
        let end = result[i..]
            .find('\n')
            .map(|n| i + n)
            .unwrap_or(result.len());
        result = format!("{}{}", &result[..i], &result[end..]);
    }
    while let Some(i) = result.find("Image read successfully") {
        let end = i + "Image read successfully".len();
        result = format!("{}{}", &result[..i], &result[end..]);
    }
    // 去掉 @file 引用文本
    let cleaned = strip_at_file_refs(&result);
    (cleaned.trim().to_string(), paths)
}

fn extract_json_file_path(text: &str) -> Option<String> {
    let i = text.find("\"filePath\"")?;
    let rest = &text[i..];
    let colon = rest.find(':')?;
    let q1 = rest[colon..].find('"')? + colon + 1;
    let q2 = rest[q1..].find('"')? + q1;
    Some(rest[q1..q2].to_string())
}

fn strip_at_file_refs(text: &str) -> String {
    use once_cell::sync::Lazy;
    use regex_lite::Regex;
    static RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"@\[?[A-Za-z0-9_./-]+\.[A-Za-z0-9]+\]?").unwrap());
    RE.replace_all(text, "").to_string()
}

fn read(conn: &Connection, sid: &str) -> Result<Vec<Msg>, String> {
    let parts = load_parts(conn, sid)?;
    let messages = load_messages(conn, sid)?;
    read_from_data(messages, parts)
}

// ── SQL 分页读取（尾部优先）────────────────────────────────────────────
//
// opencode 的会话数据在 SQLite 里（message/part 行），字节窗口引擎用不上；
// 分页 = 按 (session_id, time_created, id) 索引（建库自带）倒序取 limit+1 条：
// 尾页即「最后 limit 条消息」，多出的那条只用来判定 has_older 后丢弃（下一页
// 按游标会完整取回，跨页不重不漏）。只碰本页消息及其 parts 的行，几百 MB 的
// 大会话翻页也是 O(页大小)。
// 页内状态取舍与其它 agent 的分页一致：跨消息合并（@file 注入剥离、系统块拆分
// 等）在页窗口内生效；跨页上下文依赖由全量 read 兜底的场景（搜索/统计）不走此路。

/// 分页游标：`opmsg:<time_created_ms>:<message_id>`，指向「当前页最老一条消息」，
/// 下一页取严格早于它的消息。对前端不透明，原样传回即可。
pub(crate) fn format_msg_cursor(time_created: i64, message_id: &str) -> String {
    format!("opmsg:{time_created}:{message_id}")
}

/// 游标解析失败一律返回 None → 回落尾页（宁可重读，不可给出错页）。
pub(crate) fn parse_msg_cursor(cursor: &str) -> Option<(i64, &str)> {
    let rest = cursor.strip_prefix("opmsg:")?;
    let (t, id) = rest.split_once(':')?;
    Some((t.parse::<i64>().ok()?, id))
}

/// 把倒序取回的 message 行（最多 limit+1 条）切成一页：返回页内消息（时间正序，
/// 直接喂 [`read_from_data`]）、has_older、下一页游标。本地与远程共用这同一份
/// 分页数学，保证两侧翻页行为完全一致。
pub(crate) fn page_from_desc_rows(
    mut rows_desc: Vec<(String, Value, i64)>,
    limit: usize,
) -> (Vec<(String, Value, i64)>, bool, Option<String>) {
    let has_older = rows_desc.len() > limit;
    if has_older {
        rows_desc.truncate(limit);
    }
    let cursor = if has_older {
        match rows_desc.last() {
            Some((id, _, t)) => Some(format_msg_cursor(*t, id)),
            None => None,
        }
    } else {
        None
    };
    rows_desc.reverse();
    (rows_desc, has_older, cursor)
}

/// 只加载本页消息的 parts（按 message_id IN 走 `part_message_id_id_idx`），
/// 输出形状与 [`load_parts`] 一致，直接喂 [`read_from_data`]。
fn load_parts_for_messages(
    conn: &Connection,
    sid: &str,
    message_ids: &[String],
) -> Result<HashMap<String, Vec<Value>>, String> {
    if message_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let placeholders = std::iter::repeat("?")
        .take(message_ids.len())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT message_id, data FROM part WHERE session_id = ?1 AND message_id IN ({placeholders}) ORDER BY time_created, id"
    );
    let mut bind: Vec<&str> = vec![sid];
    bind.extend(message_ids.iter().map(String::as_str));
    let mut stmt = conn.prepare(&sql).map_err(db_err)?;
    let rows = stmt
        .query_map(params_from_iter(bind.iter()), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(db_err)?;
    let mut map: HashMap<String, Vec<Value>> = HashMap::new();
    for row in rows {
        let (mid, data) = row.map_err(db_err)?;
        if let Ok(v) = serde_json::from_str::<Value>(&data) {
            map.entry(mid).or_default().push(v);
        }
    }
    Ok(map)
}

/// 本地 SQL 分页读取。游标无效（含 None）一律回落尾页；不额外做页缓存 ——
/// 索引点查本身就是 O(页大小)，库连接又是进程内复用的。
pub(crate) fn read_page(
    conn: &Connection,
    sid: &str,
    limit: usize,
    cursor: Option<&str>,
) -> Result<SessionMsgPage, String> {
    let fetch = limit.saturating_add(1) as i64;
    let rows_desc: Vec<(String, Value, i64)> = match cursor.and_then(parse_msg_cursor) {
        None => {
            let mut stmt = conn
                .prepare(
                    "SELECT id, data, time_created FROM message WHERE session_id = ?1 \
                     ORDER BY time_created DESC, id DESC LIMIT ?2",
                )
                .map_err(db_err)?;
            let rows = stmt
                .query_map(params![sid, fetch], message_row)
                .map_err(db_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db_err)?;
            rows
        }
        Some((t, id)) => {
            let mut stmt = conn
                .prepare(
                    "SELECT id, data, time_created FROM message WHERE session_id = ?1 \
                     AND (time_created < ?2 OR (time_created = ?2 AND id < ?3)) \
                     ORDER BY time_created DESC, id DESC LIMIT ?4",
                )
                .map_err(db_err)?;
            let rows = stmt
                .query_map(params![sid, t, id, fetch], message_row)
                .map_err(db_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db_err)?;
            rows
        }
    };
    let (page_msgs, has_older, cursor) = page_from_desc_rows(rows_desc, limit);
    let ids: Vec<String> = page_msgs.iter().map(|(id, _, _)| id.clone()).collect();
    let parts = load_parts_for_messages(conn, sid, &ids)?;
    let mut messages = read_from_data(page_msgs, parts)?;
    crate::agents::pagination::truncate_msg_payloads(&mut messages);
    Ok(SessionMsgPage {
        messages,
        has_older,
        cursor,
    })
}

/// message 行 → read_from_data 的输入三元组（坏 data 按空对象处理，与远程一致）。
fn message_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, Value, i64)> {
    let data: String = r.get(1)?;
    Ok((
        r.get::<_, String>(0)?,
        serde_json::from_str::<Value>(&data).unwrap_or(Value::Null),
        r.get::<_, i64>(2)?,
    ))
}

/// 从已加载的 message / part 数据组装 Msg[]。**不依赖 rusqlite** —— 本地从
/// `open_db()` 查、远程从 sqlite3 CLI 结果解析后，都喂给这一个函数，保证
/// 本地与远程渲染完全一致。
pub(crate) fn read_from_data(
    messages: Vec<(String, Value, i64)>,
    mut parts: HashMap<String, Vec<Value>>,
) -> Result<Vec<Msg>, String> {
    let mut msgs: Vec<Msg> = Vec::new();
    for (mid, env, t_col) in messages {
        let role = env
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("user")
            .to_string();
        let ts_ms = env
            .pointer("/time/created")
            .and_then(Value::as_i64)
            .unwrap_or(t_col);
        let model = env
            .get("modelID")
            .and_then(Value::as_str)
            .map(str::to_string);
        let mut blocks: Vec<Block> = Vec::new();
        let mut system_blocks: Vec<Block> = Vec::new();
        for p in parts.remove(&mid).unwrap_or_default() {
            if role == "user" {
                if let Some(t) = p.get("type").and_then(Value::as_str) {
                    if t == "text" {
                        if let Some(text) = p.get("text").and_then(Value::as_str) {
                            if is_system_text(text) {
                                system_blocks.push(text_block("text", text));
                                continue;
                            }
                        }
                    }
                }
            }
            part_into_blocks(&p, &mut blocks);
        }
        // 系统注入 → 独立 Msg，不跟用户正文混
        if !system_blocks.is_empty() {
            msgs.push(Msg {
                uuid: None,
                role: "user".into(),
                timestamp: ms_to_iso(ts_ms),
                model: None,
                sidechain: false,
                blocks: system_blocks,
                meta_kind: Some("system".into()),
            });
        }
        // opencode 的 @file 引用会把 Read tool 的完整输出注入到 user message 文本里，
        // 剥离后提取文件路径作为 file chip（已有的不重复添加）。
        if role == "user" {
            let mut all_paths: Vec<String> = Vec::new();
            for b in &mut blocks {
                if b.kind == "text" {
                    if let Some(ref text) = b.text {
                        let (cleaned, paths) = strip_read_tool_injections(text);
                        if !paths.is_empty() || cleaned != *text {
                            b.text = if cleaned.is_empty() {
                                None
                            } else {
                                Some(cleaned)
                            };
                            all_paths.extend(paths);
                        }
                    }
                }
            }
            blocks.retain(|b| {
                !(b.kind == "text"
                    && b.text.as_deref().map(|s| s.is_empty()).unwrap_or(true)
                    && b.image_src.is_none())
            });
            let existing_images: Vec<String> = blocks
                .iter()
                .filter(|b| b.kind == "image")
                .filter_map(|b| b.image_src.clone())
                .collect();
            let existing_files: Vec<String> = blocks
                .iter()
                .filter(|b| b.kind == "file")
                .filter_map(|b| b.file_path.clone())
                .collect();
            let mut extra: Vec<Block> = Vec::new();
            for p in all_paths {
                let fname = p.rsplit('/').next().unwrap_or("");
                let is_img_path = PathBuf::from(&p)
                    .extension()
                    .map(|e| {
                        matches!(
                            e.to_str().unwrap_or(""),
                            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico"
                        )
                    })
                    .unwrap_or(false);
                // "file" part 已经用 data: URL 创建了图片 → 按文件名去重
                if is_img_path && existing_images.iter().any(|_| true) {
                    continue;
                }
                let file_dup = existing_files
                    .iter()
                    .chain(extra.iter().filter_map(|b| b.file_path.as_ref()))
                    .any(|f| f.ends_with(fname));
                if file_dup {
                    continue;
                }
                let pb = PathBuf::from(&p);
                if pb.exists() && !pb.is_dir() && crate::util::is_image_file(&pb) {
                    extra.push(Block {
                        kind: "image".into(),
                        image_src: Some(p),
                        ..Default::default()
                    });
                } else {
                    extra.push(Block {
                        kind: "file".into(),
                        file_path: Some(p),
                        ..Default::default()
                    });
                }
            }
            if !extra.is_empty() {
                blocks.splice(0..0, extra);
            }
        }
        if blocks.is_empty() {
            continue;
        }
        // opencode 会把 skill/context 文件整段注入到 user message 里（只有一个长
        // markdown text part，以 `# ` 开头）——标记为 context，前端按系统块渲染。
        let meta_kind = if role == "user" && is_injected_context(&blocks) {
            Some("context".into())
        } else {
            None
        };
        msgs.push(Msg {
            uuid: Some(mid),
            role,
            timestamp: ms_to_iso(ts_ms),
            model,
            sidechain: false,
            blocks,
            meta_kind,
        });
    }
    Ok(msgs)
}

fn last_user_text_sql(conn: &Connection, sid: &str) -> Option<String> {
    let mut stmt = conn
        .prepare(
            "SELECT p.data FROM part p \
         JOIN message m ON p.message_id = m.id \
         WHERE m.session_id = ?1 \
         AND json_extract(m.data, '$.role') = 'user' \
         AND json_extract(p.data, '$.type') = 'text' \
         ORDER BY m.time_created DESC \
         LIMIT 10",
        )
        .ok()?;
    let mut rows = stmt.query(rusqlite::params![sid]).ok()?;
    while let Ok(Some(row)) = rows.next() {
        let raw: String = row.get(0).ok()?;
        let v: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
        let text = v.get("text").and_then(Value::as_str).unwrap_or("");
        if is_system_text(text) || is_injected_context_text(text) {
            continue;
        }
        let clean = crate::util::truncate_subtitle(text);
        if !clean.is_empty() {
            return Some(clean);
        }
    }
    None
}

fn read_turns_impl(conn: &Connection, sid: &str) -> Result<Vec<Turn>, String> {
    let mut parts = load_parts(conn, sid)?;
    let messages = load_messages(conn, sid)?;
    let mut turns: Vec<Turn> = Vec::new();
    let mut cur: Option<Turn> = None;

    for (mid, env, t_col) in messages {
        let role = env.get("role").and_then(Value::as_str).unwrap_or("");
        let ts_ms = env
            .pointer("/time/created")
            .and_then(Value::as_i64)
            .unwrap_or(t_col);
        let mps = parts.remove(&mid).unwrap_or_default();

        match role {
            "user" => {
                if let Some(t) = cur.take() {
                    turns.push(t);
                }
                let user_text: String = mps
                    .iter()
                    .filter(|p| p.get("type").and_then(Value::as_str) == Some("text"))
                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n");
                cur = Some(Turn {
                    timestamp_ms: ts_ms,
                    user_message: user_text,
                    ..Default::default()
                });
            }
            "assistant" => {
                let turn = cur.get_or_insert_with(|| Turn {
                    timestamp_ms: ts_ms,
                    ..Default::default()
                });
                let mut tools: Vec<String> = Vec::new();
                let mut bash_commands: Vec<String> = Vec::new();
                let mut mcp_servers: Vec<String> = Vec::new();
                let mut has_agent_spawn = false;
                for p in &mps {
                    if p.get("type").and_then(Value::as_str) != Some("tool") {
                        continue;
                    }
                    let Some(name) = p.get("tool").and_then(Value::as_str) else {
                        continue;
                    };
                    tools.push(name.to_string());
                    if name == "task" {
                        has_agent_spawn = true;
                    }
                    if name == "bash" {
                        if let Some(cmd) = p
                            .pointer("/state/input/command")
                            .and_then(Value::as_str)
                            .and_then(extract_first_command)
                        {
                            bash_commands.push(cmd);
                        }
                    }
                    if let Some(server) = extract_mcp_server(name) {
                        mcp_servers.push(server);
                    }
                }
                let usage = env.get("tokens").map(usage_from_tokens).unwrap_or_default();
                // cost 直接用库里记录的真实值 —— opencode 可挂任意模型，价目表推不出。
                let cost_usd = env.get("cost").and_then(Value::as_f64).unwrap_or(0.0);
                let mode = env.get("mode").and_then(Value::as_str).unwrap_or("");
                let agent = env.get("agent").and_then(Value::as_str).unwrap_or("");
                turn.calls.push(CallRecord {
                    call_count: 1,
                    model: env
                        .get("modelID")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    message_id: Some(mid),
                    usage,
                    cost_usd,
                    pricing_missing: false,
                    pricing_estimated: false,
                    cost_source: crate::stats::types::CostSource::Unknown,
                    tools,
                    bash_commands,
                    mcp_servers,
                    has_plan_mode: mode == "plan" || agent == "plan",
                    has_agent_spawn,
                });
            }
            _ => {}
        }
    }
    if let Some(t) = cur {
        turns.push(t);
    }
    Ok(turns)
}

fn list_projects_impl(
    conn: &Connection,
    include_archived: bool,
) -> Result<Vec<ProjectInfo>, String> {
    let mut stmt = conn
        .prepare(&LIST_PROJECTS_SQL.replace("(1 OR", &format!("({} OR", include_archived as i64)))
        .map_err(db_err)?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>("id")?,
                r.get::<_, String>("worktree")?,
                r.get::<_, i64>("session_count")?,
                r.get::<_, i64>("last_modified")?,
            ))
        })
        .map_err(db_err)?;
    let mut out = Vec::new();
    for row in rows {
        let (id, worktree, count, last) = row.map_err(db_err)?;
        // 没有可见会话的项目不进侧栏（归档开关切开后自然回来）
        if count == 0 {
            continue;
        }
        // `global` 是 opencode 的"未归类"大杂烩（worktree="/" 无意义），
        // 其会话由 append_global_dir_projects 按 directory 拆分展示，整行隐藏。
        if id == GLOBAL_PROJECT_ID {
            continue;
        }
        out.push(ProjectInfo {
            dir_name: id,
            display_path: worktree.clone(),
            session_count: count.max(0) as usize,
            last_modified: last.max(0) as u64,
            exists: Path::new(&worktree).is_dir(),
            bookmarked: false,
            parent_dir_name: None,
            worktree_name: None,
        });
    }
    append_global_dir_projects(conn, &mut out, include_archived)?;
    out.sort_by_key(|p| std::cmp::Reverse(p.last_modified));
    Ok(out)
}

/// 把 `global` 项目（worktree="/"）的会话按 `directory` 拆成伪项目。
/// 目录已被真实 project 占用的跳过 —— 那些会话由 list_sessions/stats 的
/// "收养"语义并入真实项目，避免同路径双条目。
fn append_global_dir_projects(
    conn: &Connection,
    out: &mut Vec<ProjectInfo>,
    include_archived: bool,
) -> Result<(), String> {
    let mut stmt = conn
        .prepare(
            "SELECT s.directory, COUNT(s.id), MAX(s.time_updated) FROM session s \
             WHERE s.project_id = ?1 AND s.parent_id IS NULL \
               AND (?2 OR s.time_archived IS NULL) \
             GROUP BY s.directory",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![GLOBAL_PROJECT_ID, include_archived], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .map_err(db_err)?;
    let claimed: std::collections::HashSet<&str> = out
        .iter()
        .map(|p| p.display_path.as_str())
        .collect();
    let mut extra = Vec::new();
    for row in rows {
        let (dir, count, last) = row.map_err(db_err)?;
        if count == 0 {
            continue;
        }
        let display = if dir.is_empty() {
            "(unknown directory)".to_string()
        } else {
            dir.clone()
        };
        if claimed.contains(display.as_str()) {
            continue;
        }
        extra.push(ProjectInfo {
            dir_name: format!("{GLOBAL_DIR_PREFIX}{dir}"),
            display_path: display,
            session_count: count.max(0) as usize,
            last_modified: last.max(0) as u64,
            exists: !dir.is_empty() && Path::new(&dir).is_dir(),
            bookmarked: false,
            parent_dir_name: None,
            worktree_name: None,
        });
    }
    out.append(&mut extra);
    Ok(())
}

/// 真实项目可能"收养"曾挂在 `global` 下、directory 与其 worktree 相同的会话
/// （例如目录后来 git init，opencode 才建 project 行）。
/// 返回 `Some(dir)` 表示收养该目录；None 表示不收养（worktree 为空 /
/// 非真实项目），NULL 与任何 `s.directory` 比较恒假，查询天然安全。
fn adopted_global_dir(conn: &Connection, project_key: &str) -> Option<String> {
    let worktree: String = conn
        .query_row(
            "SELECT worktree FROM project WHERE id = ?1",
            params![project_key],
            |r| r.get(0),
        )
        .unwrap_or_default();
    if worktree.is_empty() {
        None
    } else {
        Some(worktree)
    }
}

/// list_sessions/stats 的统一 WHERE：真实项目 `?1` 直接命中 + 收养 `?2/?3`；
/// 伪项目 `global:<dir>` 作为 `?1` 永不命中任何 project_id，由 `?2/?3` 按目录过滤。
fn session_scope_sql() -> String {
    "(s.project_id = ?1 OR (s.project_id = ?2 AND s.directory = ?3))".to_string()
}

/// `?3` 占位的目录过滤值：伪项目 key → key 里的目录；真实项目 → 收养的 worktree。
fn scope_dir_of(conn: &Connection, project_key: &str) -> Option<String> {
    if let Some(dir) = global_dir_of(project_key) {
        return Some(dir.to_string());
    }
    adopted_global_dir(conn, project_key)
}

fn list_sessions_impl(
    conn: &Connection,
    project_key: &str,
    offset: usize,
    limit: usize,
    include_archived: bool,
) -> Result<SessionPage, String> {
    // 统一查询形态（session_scope_sql）：伪项目 `global:<dir>` 作为 `?1` 永不
    // 命中任何 project_id，由 `?2/?3` 按目录过滤；真实项目 `?1` 直接命中并
    // "收养"同目录的 global 会话。
    let scope_dir = scope_dir_of(conn, project_key);
    let total: i64 = conn
        .query_row(
            &format!(
                "SELECT COUNT(*) FROM session s WHERE {} \
                 AND s.parent_id IS NULL AND (?4 OR s.time_archived IS NULL)",
                session_scope_sql()
            ),
            params![project_key, GLOBAL_PROJECT_ID, scope_dir, include_archived],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    let limit_i = i64::try_from(limit).unwrap_or(i64::MAX);
    let offset_i = i64::try_from(offset).unwrap_or(i64::MAX);
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {SESSION_COLS} FROM session s WHERE {} \
             AND s.parent_id IS NULL AND (?4 OR s.time_archived IS NULL) \
             ORDER BY s.time_updated DESC LIMIT ?5 OFFSET ?6",
            session_scope_sql()
        ))
        .map_err(db_err)?;
    let rows = stmt
        .query_map(
            params![
                project_key,
                GLOBAL_PROJECT_ID,
                scope_dir,
                include_archived,
                limit_i,
                offset_i
            ],
            row_to_meta,
        )
        .map_err(db_err)?;
    let mut sessions = Vec::new();
    for row in rows {
        sessions.push(row.map_err(db_err)?);
    }
    Ok(SessionPage {
        total: total.max(0) as usize,
        sessions,
    })
}

/// 统计口径的会话发现：**不过滤** parent / 归档 —— 子 agent 会话和归档会话都是
/// 实打实的 API 花费。伪项目与"收养"语义与 list_sessions_impl 一致（同一查询形态）。
fn stats_sessions_impl(conn: &Connection, project_key: &str) -> Result<Vec<SessionMeta>, String> {
    let scope_dir = scope_dir_of(conn, project_key);
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {SESSION_COLS} FROM session s WHERE {} ORDER BY s.time_updated DESC",
            session_scope_sql()
        ))
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![project_key, GLOBAL_PROJECT_ID, scope_dir], row_to_meta)
        .map_err(db_err)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(db_err)?);
    }
    Ok(out)
}

/// 单会话统计的同伴：它派生的子 agent 会话（parent_id = 该会话）。
fn companion_sessions_impl(conn: &Connection, sid: &str) -> Result<Vec<SessionMeta>, String> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {SESSION_COLS} FROM session s WHERE s.parent_id = ?1 ORDER BY s.time_created"
        ))
        .map_err(db_err)?;
    let rows = stmt.query_map(params![sid], row_to_meta).map_err(db_err)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(db_err)?);
    }
    Ok(out)
}

// ── SessionSource 实现 ──

impl SessionSource for OpencodeSource {
    fn name(&self) -> &'static str {
        "opencode"
    }

    fn list_projects(
        &self,
        _include_codex_internal: bool,
        include_codex_archived: bool,
    ) -> Result<Vec<ProjectInfo>, String> {
        // 没装过 / 没跑过 opencode → 空列表而非报错（与其它 agent 的空目录行为一致）
        if !db_path().is_file() {
            return Ok(Vec::new());
        }
        let conn = open_db()?;
        list_projects_impl(&conn, include_codex_archived)
    }

    fn list_sessions(
        &self,
        project_key: &str,
        offset: usize,
        limit: usize,
        _include_codex_internal: bool,
        include_codex_archived: bool,
    ) -> Result<SessionPage, String> {
        if !db_path().is_file() {
            return Ok(SessionPage {
                total: 0,
                sessions: Vec::new(),
            });
        }
        let conn = open_db()?;
        list_sessions_impl(&conn, project_key, offset, limit, include_codex_archived)
    }

    fn read_session(&self, path: &str) -> Result<Vec<Msg>, String> {
        let sid = session_id_of(path)?;
        let conn = open_db()?;
        read(&conn, sid)
    }

    /// 尾部优先 SQL 分页：走 (session_id, time_created, id) 索引只取本页，
    /// 打开速度与库大小解耦。与全量 read 共用 [`read_from_data`] 同一份装配。
    fn read_session_page(
        &self,
        path: &str,
        _leaf_id: Option<&str>,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<SessionMsgPage, String> {
        let sid = session_id_of(path)?;
        let conn = open_db()?;
        read_page(&conn, sid, limit, cursor)
    }

    /// 库型源没有文件 mtime：单会话活动时间 = `session.time_updated`（毫秒）。
    /// 与 [`Self::source_mtime`]（整个库文件的 mtime，作为缓存锚点）分开 ——
    /// 这里要求**按会话**精确，避免同库其他会话的活动污染本会话的运行状态。
    fn session_activity_mtime(&self, path: &str) -> u64 {
        session_time_updated(path).unwrap_or(0)
    }

    fn rename_session(&self, path: &Path, name: &str) -> Result<(), String> {
        let trimmed = validate_rename_name(name)?;
        let sid = session_id_of(&path.to_string_lossy())?.to_string();
        // 唯一直接写 opencode 库的操作：单列 UPDATE，WAL + busy_timeout 下与 TUI 并发安全。
        let conn = open_db_rw()?;
        let n = conn
            .execute(
                "UPDATE session SET title = ?1, time_updated = ?2 WHERE id = ?3",
                params![trimmed, now_millis() as i64, sid],
            )
            .map_err(db_err)?;
        if n == 0 {
            return Err("Session not found in opencode database".to_string());
        }
        Ok(())
    }

    fn validate_session_path(&self, path: &Path) -> Result<(), String> {
        if is_virtual_path(&path.to_string_lossy()) {
            Ok(())
        } else {
            Err("Not an opencode session path".to_string())
        }
    }

    fn trash_title(&self, path: &Path) -> String {
        // 回收站 dump（P2 落地）首行：{"kind":"opencode-session","session":{…session 行…}}
        let Ok(f) = fs::File::open(path) else {
            return String::new();
        };
        let mut first = String::new();
        if std::io::BufReader::new(f).read_line(&mut first).is_err() {
            return String::new();
        }
        let Ok(v) = serde_json::from_str::<Value>(&first) else {
            return String::new();
        };
        v.pointer("/session/title")
            .or_else(|| v.get("title"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    }

    fn resume_command(&self, session_id: &str, _path: &str) -> AgentCommand {
        AgentCommand::new("opencode")
            .arg("--session")
            .arg(session_id)
    }

    fn new_session_command(&self) -> AgentCommand {
        AgentCommand::new("opencode")
    }

    fn image_src(&self, block: &Value) -> Option<String> {
        file_part_image_src(block)
    }

    fn usage_summary(&self, path: &str) -> Result<UsageSummary, String> {
        let sid = session_id_of(path)?;
        let conn = open_db()?;
        let u = conn
            .query_row(
                "SELECT tokens_input, tokens_output, tokens_reasoning, tokens_cache_read, tokens_cache_write \
                 FROM session WHERE id = ?1",
                params![sid],
                |r| {
                    Ok(UsageSummary {
                        input_tokens: r.get::<_, i64>(0)?.max(0) as u64,
                        output_tokens: r.get::<_, i64>(1)?.max(0) as u64,
                        reasoning_output_tokens: r.get::<_, i64>(2)?.max(0) as u64,
                        cache_read_input_tokens: r.get::<_, i64>(3)?.max(0) as u64,
                        cache_creation_input_tokens: r.get::<_, i64>(4)?.max(0) as u64,
                        cache_creation_1h_input_tokens: 0,
                        total: 0,
                    })
                },
            )
            .map_err(db_err)?;
        Ok(u.finalize())
    }

    fn context_usage(&self, path: &str) -> Result<UsageSummary, String> {
        let sid = session_id_of(path)?;
        let conn = open_db()?;
        // 末尾第一条带非零 usage 的 assistant message ≈ 当前上下文规模
        let mut stmt = conn
            .prepare(
                "SELECT data FROM message WHERE session_id = ?1 ORDER BY time_created DESC, id DESC LIMIT 50",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![sid], |r| r.get::<_, String>(0))
            .map_err(db_err)?;
        for row in rows {
            let Ok(data) = row else { continue };
            let Ok(env) = serde_json::from_str::<Value>(&data) else {
                continue;
            };
            if env.get("role").and_then(Value::as_str) != Some("assistant") {
                continue;
            }
            if let Some(t) = env.get("tokens") {
                let u = usage_from_tokens(t);
                if u.total > 0 {
                    return Ok(u);
                }
            }
        }
        Ok(UsageSummary::default())
    }

    fn last_prompt(&self, path: &str) -> Result<Option<String>, String> {
        let sid = session_id_of(path)?;
        let conn = open_db()?;
        Ok(last_user_text_sql(&conn, sid))
    }

    fn read_turns(&self, path: &str) -> Result<Vec<Turn>, String> {
        let sid = session_id_of(path)?;
        let conn = open_db()?;
        read_turns_impl(&conn, sid)
    }

    fn discover_stats_sessions(&self, project_key: &str) -> Result<Vec<SessionMeta>, String> {
        if !db_path().is_file() {
            return Ok(Vec::new());
        }
        let conn = open_db()?;
        stats_sessions_impl(&conn, project_key)
    }

    fn discover_session_companions(&self, path: &str) -> Vec<SessionMeta> {
        let Ok(sid) = session_id_of(path) else {
            return Vec::new();
        };
        let Ok(conn) = open_db() else {
            return Vec::new();
        };
        companion_sessions_impl(&conn, sid).unwrap_or_default()
    }

    fn source_mtime(&self, _path: &str) -> u64 {
        // 库文件（含 WAL）的 mtime 作为所有会话的失效锚点：粗粒度但绝不漏失效，
        // 而 opencode 的单会话重读只是一次索引查询，过度失效的代价可忽略。
        let db = db_path();
        let wal = db.with_extension("db-wal");
        mtime_millis(&db).max(mtime_millis(&wal))
    }

    fn contains_text(&self, path: &str, q_lower: &str) -> bool {
        let Ok(sid) = session_id_of(path) else {
            return false;
        };
        let Ok(conn) = open_db() else {
            return false;
        };
        // instr(lower(x), q)：ASCII 大小写折叠与 file_contains_ci 对齐；CJK 无大小写直接匹配。
        // 只是预筛 —— 命中后仍由 find_text_hit 在「用户消息 text 块」里做精确匹配。
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM part WHERE session_id = ?1 AND instr(lower(data), ?2) > 0)",
            params![sid, q_lower],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false)
    }

    fn watch_target(&self, _path: &str) -> Option<PathBuf> {
        // 实时 tail 盯库文件：任何会话写入都会动 WAL；fingerprint 短路让无关写入
        // 只花一次 stat。WAL 被 checkpoint 清掉时退回主库文件。
        let db = db_path();
        let wal = db.with_extension("db-wal");
        Some(if wal.exists() { wal } else { db })
    }
}

// ── 测试 ──

#[cfg(test)]
mod tests {
    use super::*;

    /// 内存库 + 最小 schema（只建查询用到的列）。
    fn test_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE project (
                id TEXT PRIMARY KEY, worktree TEXT NOT NULL, time_updated INTEGER NOT NULL
             );
             CREATE TABLE session (
                id TEXT PRIMARY KEY, project_id TEXT NOT NULL, parent_id TEXT,
                slug TEXT NOT NULL DEFAULT '', title TEXT NOT NULL DEFAULT '',
                directory TEXT NOT NULL DEFAULT '',
                tokens_input INTEGER NOT NULL DEFAULT 0, tokens_output INTEGER NOT NULL DEFAULT 0,
                tokens_reasoning INTEGER NOT NULL DEFAULT 0, tokens_cache_read INTEGER NOT NULL DEFAULT 0,
                tokens_cache_write INTEGER NOT NULL DEFAULT 0, cost REAL NOT NULL DEFAULT 0,
                time_created INTEGER NOT NULL DEFAULT 0, time_updated INTEGER NOT NULL DEFAULT 0,
                time_archived INTEGER
             );
             CREATE TABLE message (
                id TEXT PRIMARY KEY, session_id TEXT NOT NULL,
                time_created INTEGER NOT NULL DEFAULT 0, data TEXT NOT NULL
             );
             CREATE TABLE part (
                id TEXT PRIMARY KEY, message_id TEXT NOT NULL, session_id TEXT NOT NULL,
                time_created INTEGER NOT NULL DEFAULT 0, data TEXT NOT NULL
             );",
        )
        .unwrap();
        conn
    }

    fn insert_msg(conn: &Connection, sid: &str, mid: &str, t: i64, data: &Value) {
        conn.execute(
            "INSERT INTO message (id, session_id, time_created, data) VALUES (?1, ?2, ?3, ?4)",
            params![mid, sid, t, data.to_string()],
        )
        .unwrap();
    }

    fn insert_part(conn: &Connection, sid: &str, mid: &str, pid: &str, t: i64, data: &Value) {
        conn.execute(
            "INSERT INTO part (id, message_id, session_id, time_created, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![pid, mid, sid, t, data.to_string()],
        )
        .unwrap();
    }

    fn seed_basic_session(conn: &Connection) {
        conn.execute(
            "INSERT INTO project (id, worktree, time_updated) VALUES ('proj1', '/tmp/demo', 100)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO session (id, project_id, slug, title, directory, time_created, time_updated,
                tokens_input, tokens_output, tokens_reasoning, tokens_cache_read, tokens_cache_write)
             VALUES ('ses_a', 'proj1', 'lucky-moon', 'Greeting', '/tmp/demo', 1000, 2000,
                100, 20, 5, 30, 10)",
            [],
        )
        .unwrap();
        // user: hello
        insert_msg(
            conn,
            "ses_a",
            "msg_1",
            1000,
            &serde_json::json!({"role":"user","time":{"created":1000}}),
        );
        insert_part(
            conn,
            "ses_a",
            "msg_1",
            "prt_1",
            1000,
            &serde_json::json!({"type":"text","text":"hello opencode"}),
        );
        // assistant: reasoning + text + tool
        insert_msg(
            conn,
            "ses_a",
            "msg_2",
            1001,
            &serde_json::json!({
                "role":"assistant","modelID":"deepseek-v4-pro","providerID":"deepseek",
                "cost":0.005,"mode":"build",
                "tokens":{"input":100,"output":20,"reasoning":5,"cache":{"read":30,"write":10}},
                "time":{"created":1001,"completed":1500}
            }),
        );
        insert_part(
            conn,
            "ses_a",
            "msg_2",
            "prt_2",
            1001,
            &serde_json::json!({"type":"reasoning","text":"let me think"}),
        );
        insert_part(
            conn,
            "ses_a",
            "msg_2",
            "prt_3",
            1002,
            &serde_json::json!({"type":"text","text":"Hi!"}),
        );
        insert_part(
            conn,
            "ses_a",
            "msg_2",
            "prt_4",
            1003,
            &serde_json::json!({
                "type":"tool","tool":"bash","callID":"call_1",
                "state":{"status":"completed","input":{"command":"git status"},"output":"clean"}
            }),
        );
    }

    #[test]
    fn read_maps_parts_to_blocks_in_order() {
        let conn = test_db();
        seed_basic_session(&conn);
        let msgs = read(&conn, "ses_a").unwrap();
        assert_eq!(msgs.len(), 2);

        assert_eq!(msgs[0].role, "user");
        assert_eq!(msgs[0].uuid.as_deref(), Some("msg_1"));
        assert_eq!(msgs[0].blocks[0].kind, "text");
        assert_eq!(msgs[0].blocks[0].text.as_deref(), Some("hello opencode"));

        let a = &msgs[1];
        assert_eq!(a.role, "assistant");
        assert_eq!(a.model.as_deref(), Some("deepseek-v4-pro"));
        assert_eq!(a.blocks.len(), 4); // thinking + text + tool_use + tool_result
        assert_eq!(a.blocks[0].kind, "thinking");
        assert_eq!(a.blocks[1].kind, "text");
        assert_eq!(a.blocks[2].kind, "tool_use");
        assert_eq!(a.blocks[2].tool_name.as_deref(), Some("bash"));
        assert!(a.blocks[2]
            .tool_input
            .as_deref()
            .unwrap()
            .contains("git status"));
        assert_eq!(a.blocks[3].kind, "tool_result");
        assert_eq!(a.blocks[3].text.as_deref(), Some("clean"));
    }

    #[test]
    fn read_skips_empty_envelope_messages() {
        let conn = test_db();
        seed_basic_session(&conn);
        // 只有信封、没有 part 的进行中消息
        insert_msg(
            &conn,
            "ses_a",
            "msg_3",
            1004,
            &serde_json::json!({"role":"assistant","modelID":"x"}),
        );
        let msgs = read(&conn, "ses_a").unwrap();
        assert_eq!(msgs.len(), 2);
    }

    #[test]
    fn tool_error_state_maps_to_error_result() {
        let conn = test_db();
        seed_basic_session(&conn);
        insert_msg(
            &conn,
            "ses_a",
            "msg_4",
            1005,
            &serde_json::json!({"role":"assistant","modelID":"m"}),
        );
        insert_part(
            &conn,
            "ses_a",
            "msg_4",
            "prt_9",
            1005,
            &serde_json::json!({
                "type":"tool","tool":"bash","callID":"c9",
                "state":{"status":"error","input":{"command":"boom"},"error":"exit 1"}
            }),
        );
        let msgs = read(&conn, "ses_a").unwrap();
        let last = msgs.last().unwrap();
        let result = last
            .blocks
            .iter()
            .find(|b| b.kind == "tool_result")
            .unwrap();
        assert!(result.is_error);
        assert_eq!(result.text.as_deref(), Some("exit 1"));
    }

    #[test]
    fn edit_tool_metadata_diff_becomes_structured_diff() {
        let conn = test_db();
        seed_basic_session(&conn);
        insert_msg(
            &conn,
            "ses_a",
            "msg_5",
            1006,
            &serde_json::json!({"role":"assistant","modelID":"m"}),
        );
        insert_part(
            &conn,
            "ses_a",
            "msg_5",
            "prt_10",
            1006,
            &serde_json::json!({
                "type":"tool","tool":"edit","callID":"c10",
                "state":{
                    "status":"completed",
                    "input":{"filePath":"/tmp/foo.ts"},
                    "output":"",
                    "metadata":{"diff":"@@ -1,2 +1,2 @@\n ctx\n-old\n+new\n"}
                }
            }),
        );
        let msgs = read(&conn, "ses_a").unwrap();
        let last = msgs.last().unwrap();
        let result = last
            .blocks
            .iter()
            .find(|b| b.kind == "tool_result")
            .unwrap();
        assert_eq!(result.file_path.as_deref(), Some("/tmp/foo.ts"));
        let hunks = result.diff.as_ref().expect("diff parsed");
        assert_eq!(hunks.len(), 1);
        assert!(hunks[0].lines.iter().any(|l| l.kind == "add"));
    }

    #[test]
    fn image_file_part_becomes_image_block() {
        let conn = test_db();
        seed_basic_session(&conn);
        insert_msg(
            &conn,
            "ses_a",
            "msg_6",
            1007,
            &serde_json::json!({"role":"user"}),
        );
        insert_part(
            &conn,
            "ses_a",
            "msg_6",
            "prt_11",
            1007,
            &serde_json::json!({
                "type":"file",
                "mime":"image/png",
                "filename":"a.png",
                "url":"data:image/png;base64,AAAA",
                "source":{"text":{"value":"[Image 1]"}}
            }),
        );
        insert_part(
            &conn,
            "ses_a",
            "msg_6",
            "prt_12",
            1008,
            &serde_json::json!({"type":"text","text":"look at [Image 1]"}),
        );
        let msgs = read(&conn, "ses_a").unwrap();
        let last = msgs.last().unwrap();
        assert_eq!(last.blocks[0].kind, "image");
        assert!(last.blocks[0]
            .image_src
            .as_deref()
            .unwrap()
            .starts_with("data:image/png"));
        assert_eq!(
            last.blocks[0].inline_placeholder.as_deref(),
            Some("[Image 1]")
        );
        assert_eq!(last.blocks[1].kind, "text");
        assert_eq!(last.blocks[1].text.as_deref(), Some("look at [Image 1]"));
    }

    #[test]
    fn list_projects_counts_visible_sessions_only() {
        let conn = test_db();
        seed_basic_session(&conn);
        // 子 agent 会话 + 归档会话都不该计入默认列表
        conn.execute(
            "INSERT INTO session (id, project_id, parent_id, slug, directory, time_created, time_updated)
             VALUES ('ses_child', 'proj1', 'ses_a', 'child', '/tmp/demo', 1500, 1500)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO session (id, project_id, slug, directory, time_created, time_updated, time_archived)
             VALUES ('ses_arch', 'proj1', 'old', '/tmp/demo', 1600, 1600, 1700)",
            [],
        )
        .unwrap();
        let projects = list_projects_impl(&conn, false).unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].session_count, 1);
        assert_eq!(projects[0].display_path, "/tmp/demo");

        let with_archived = list_projects_impl(&conn, true).unwrap();
        assert_eq!(with_archived[0].session_count, 2);
    }

    /// 非 git 目录的会话全挂在 `global` 项目（worktree="/"）下 —— 必须按
    /// directory 拆成伪项目，且 `global` 整行隐藏（用户报的 bug：新开文件夹
    /// + 终端 AI 后列表无条目、无法关注）。
    #[test]
    fn global_sessions_split_into_directory_pseudo_projects() {
        let conn = test_db();
        seed_basic_session(&conn);
        conn.execute(
            "INSERT INTO project (id, worktree, time_updated) VALUES ('global', '/', 100)",
            [],
        )
        .unwrap();
        let seed = |id: &str, dir: &str, updated: i64, parent: Option<&str>, archived: Option<i64>| {
            conn.execute(
                "INSERT INTO session (id, project_id, parent_id, slug, directory, time_created, time_updated, time_archived)
                 VALUES (?1, 'global', ?2, 's', ?3, 1000, ?4, ?5)",
                params![id, parent, dir, updated, archived],
            )
            .unwrap();
        };
        seed("ses_g1", "/Users/x/vedio-txt", 3000, None, None);
        seed("ses_g2", "/Users/x/vedio-txt", 3100, None, None);
        seed("ses_g3", "/Users/y/other", 3200, None, None);
        // 子会话 / 归档会话 / 空 directory 各自的口径
        seed("ses_gchild", "/Users/x/vedio-txt", 3300, Some("ses_g1"), None);
        seed("ses_garch", "/Users/y/other", 3400, None, Some(3500));
        seed("ses_gnone", "", 3600, None, None);

        let projects = list_projects_impl(&conn, false).unwrap();
        assert!(
            !projects.iter().any(|p| p.dir_name == "global"),
            "global 大杂烩行必须隐藏"
        );
        let vedio = projects
            .iter()
            .find(|p| p.dir_name == "global:/Users/x/vedio-txt")
            .expect("新目录伪项目必须出现");
        assert_eq!(vedio.session_count, 2);
        assert_eq!(vedio.display_path, "/Users/x/vedio-txt");
        let other = projects
            .iter()
            .find(|p| p.dir_name == "global:/Users/y/other")
            .expect("另一目录伪项目必须出现");
        assert_eq!(other.session_count, 1);
        let none = projects
            .iter()
            .find(|p| p.dir_name == "global:")
            .expect("空 directory 会话也要有归宿");
        assert_eq!(none.display_path, "(unknown directory)");

        let with_archived = list_projects_impl(&conn, true).unwrap();
        assert_eq!(
            with_archived
                .iter()
                .find(|p| p.dir_name == "global:/Users/y/other")
                .unwrap()
                .session_count,
            2
        );
    }

    /// 真实项目"收养"同目录的 global 会话（目录后来 git init 的场景），
    /// 伪项目不再重复出现，计数与 list_sessions 的 total 一致。
    #[test]
    fn real_project_adopts_global_sessions_with_same_directory() {
        let conn = test_db();
        seed_basic_session(&conn);
        conn.execute(
            "INSERT INTO session (id, project_id, slug, directory, time_created, time_updated)
             VALUES ('ses_g1', 'global', 'w', '/tmp/demo', 1000, 3000)",
            [],
        )
        .unwrap();
        // 不同目录的 global 会话不应被收养
        conn.execute(
            "INSERT INTO session (id, project_id, slug, directory, time_created, time_updated)
             VALUES ('ses_g2', 'global', 'x', '/elsewhere', 1000, 3100)",
            [],
        )
        .unwrap();

        let projects = list_projects_impl(&conn, false).unwrap();
        let proj1 = projects.iter().find(|p| p.dir_name == "proj1").unwrap();
        assert_eq!(proj1.session_count, 2, "proj1 = 自身 + 收养的 global 同目录");
        assert!(!projects.iter().any(|p| p.dir_name == "global:/tmp/demo"));
        assert!(projects.iter().any(|p| p.dir_name == "global:/elsewhere"));

        let page = list_sessions_impl(&conn, "proj1", 0, 10, false).unwrap();
        assert_eq!(page.total, 2);
        assert!(page.sessions.iter().any(|s| s.id == "ses_g1"));

        let stats = stats_sessions_impl(&conn, "proj1").unwrap();
        assert_eq!(stats.len(), 2);
    }

    /// 伪项目 key 的会话列表：按目录过滤、分页正确、路径仍是 opencode:// 虚拟路径。
    #[test]
    fn global_dir_key_lists_sessions() {
        let conn = test_db();
        seed_basic_session(&conn);
        conn.execute(
            "INSERT INTO session (id, project_id, slug, directory, time_created, time_updated)
             VALUES ('ses_g1', 'global', 'w', '/Users/x/vedio-txt', 1000, 3000)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO session (id, project_id, parent_id, slug, directory, time_created, time_updated)
             VALUES ('ses_gchild', 'global', 'ses_g1', 'c', '/Users/x/vedio-txt', 1000, 3100)",
            [],
        )
        .unwrap();
        let page = list_sessions_impl(&conn, "global:/Users/x/vedio-txt", 0, 10, false).unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.sessions[0].id, "ses_g1");
        assert_eq!(page.sessions[0].path, "opencode://ses_g1");
        assert_eq!(page.sessions[0].cwd.as_deref(), Some("/Users/x/vedio-txt"));
        // 伪 key 不应意外命中真实项目
        let page = list_sessions_impl(&conn, "global:/tmp/demo", 0, 10, false).unwrap();
        assert_eq!(page.total, 0);
    }

    #[test]
    fn list_sessions_paginates_and_maps_meta() {
        let conn = test_db();
        seed_basic_session(&conn);
        let page = list_sessions_impl(&conn, "proj1", 0, 10, false).unwrap();
        assert_eq!(page.total, 1);
        let s = &page.sessions[0];
        assert_eq!(s.id, "ses_a");
        assert_eq!(s.path, "opencode://ses_a");
        assert_eq!(s.title, "Greeting");
        assert_eq!(s.cwd.as_deref(), Some("/tmp/demo"));
        assert_eq!(s.message_count, 1); // 只数用户消息
        assert!(s.size > 0);
        assert_eq!(s.modified, 2000);
    }

    #[test]
    fn list_sessions_falls_back_to_slug_when_title_empty() {
        let conn = test_db();
        seed_basic_session(&conn);
        conn.execute("UPDATE session SET title = '' WHERE id = 'ses_a'", [])
            .unwrap();
        let page = list_sessions_impl(&conn, "proj1", 0, 10, false).unwrap();
        assert_eq!(page.sessions[0].title, "lucky-moon");
    }

    #[test]
    fn soft_delete_dumps_rows_and_restore_reinserts_them() {
        let mut conn = test_db();
        seed_basic_session(&conn);
        let dump = std::env::temp_dir().join(format!(
            "opencode-trash-test-{}-{}.jsonl",
            std::process::id(),
            now_millis()
        ));

        soft_delete_impl(&mut conn, "ses_a", &dump).unwrap();
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM session WHERE id = 'ses_a'", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap(),
            0
        );
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM message WHERE session_id = 'ses_a'",
                [],
                |r| { r.get::<_, i64>(0) }
            )
            .unwrap(),
            0
        );
        assert_eq!(OpencodeSource.trash_title(&dump), "Greeting");

        restore_impl(&mut conn, &dump).unwrap();
        let page = list_sessions_impl(&conn, "proj1", 0, 10, false).unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.sessions[0].id, "ses_a");
        assert_eq!(read(&conn, "ses_a").unwrap().len(), 2);

        let _ = fs::remove_file(dump);
    }

    #[test]
    fn read_turns_fills_model_cost_and_tools_per_call() {
        let conn = test_db();
        seed_basic_session(&conn);
        let turns = read_turns_impl(&conn, "ses_a").unwrap();
        assert_eq!(turns.len(), 1);
        let t = &turns[0];
        assert_eq!(t.user_message, "hello opencode");
        assert_eq!(t.calls.len(), 1);
        let c = &t.calls[0];
        assert_eq!(c.model, "deepseek-v4-pro");
        assert_eq!(c.message_id.as_deref(), Some("msg_2"));
        assert!((c.cost_usd - 0.005).abs() < 1e-9);
        assert_eq!(c.usage.input_tokens, 100);
        assert_eq!(c.usage.cache_read_input_tokens, 30);
        assert_eq!(c.usage.total, 165); // 100+20+5+30+10
        assert_eq!(c.tools, vec!["bash".to_string()]);
        assert_eq!(c.bash_commands, vec!["git".to_string()]);
    }

    #[test]
    fn read_turns_multiple_models_in_one_session() {
        let conn = test_db();
        seed_basic_session(&conn);
        // 同一会话里换了模型再来一轮 —— opencode 的多模型场景
        insert_msg(
            &conn,
            "ses_a",
            "msg_7",
            2000,
            &serde_json::json!({"role":"user","time":{"created":2000}}),
        );
        insert_part(
            &conn,
            "ses_a",
            "msg_7",
            "prt_20",
            2000,
            &serde_json::json!({"type":"text","text":"try another model"}),
        );
        insert_msg(
            &conn,
            "ses_a",
            "msg_8",
            2001,
            &serde_json::json!({
                "role":"assistant","modelID":"claude-sonnet-5","providerID":"anthropic",
                "cost":0.12,"tokens":{"input":10,"output":5,"reasoning":0,"cache":{"read":0,"write":0}}
            }),
        );
        insert_part(
            &conn,
            "ses_a",
            "msg_8",
            "prt_21",
            2001,
            &serde_json::json!({"type":"text","text":"ok"}),
        );
        let turns = read_turns_impl(&conn, "ses_a").unwrap();
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].calls[0].model, "deepseek-v4-pro");
        assert_eq!(turns[1].calls[0].model, "claude-sonnet-5");
        assert!((turns[1].calls[0].cost_usd - 0.12).abs() < 1e-9);
    }

    #[test]
    fn session_id_of_parses_virtual_path() {
        assert_eq!(session_id_of("opencode://ses_abc").unwrap(), "ses_abc");
        assert!(session_id_of("/real/file.jsonl").is_err());
        assert!(session_id_of("opencode://").is_err());
    }

    #[test]
    fn usage_from_tokens_handles_missing_fields() {
        let u = usage_from_tokens(&serde_json::json!({"input": 7}));
        assert_eq!(u.input_tokens, 7);
        assert_eq!(u.cache_read_input_tokens, 0);
        assert_eq!(u.total, 7);
    }

    #[test]
    fn file_part_image_src_rejects_non_image() {
        assert!(file_part_image_src(&serde_json::json!({
            "type":"file","mime":"application/pdf","url":"data:application/pdf;base64,AA"
        }))
        .is_none());
        assert_eq!(
            file_part_image_src(&serde_json::json!({
                "type":"file","mime":"image/jpeg","url":"data:image/jpeg;base64,BB"
            })),
            Some("data:image/jpeg;base64,BB".to_string())
        );
    }

    // ── SQL 分页（尾部优先）与全量读取的一致性 ──

    /// 交错 user/assistant 的 n 条消息，每条一个 text part，正文 `body-{i}`。
    fn seed_paging_session(conn: &Connection, sid: &str, n: usize) {
        for i in 0..n {
            let role = if i % 2 == 0 { "user" } else { "assistant" };
            insert_msg(
                conn,
                sid,
                &format!("msg_{i:04}"),
                1000 + i as i64,
                &serde_json::json!({"role": role, "time": {"created": 1000 + i as i64}}),
            );
            insert_part(
                conn,
                sid,
                &format!("msg_{i:04}"),
                &format!("prt_{i:04}"),
                1000 + i as i64,
                &serde_json::json!({"type": "text", "text": format!("body-{i}")}),
            );
        }
    }

    fn first_text(m: &Msg) -> String {
        m.blocks.iter().find_map(|b| b.text.clone()).unwrap_or_default()
    }

    #[test]
    fn opencode_paged_read_matches_full_read_across_pages() {
        let conn = test_db();
        seed_paging_session(&conn, "ses_pg", 250);
        let full = read(&conn, "ses_pg").unwrap();
        assert_eq!(full.len(), 250);
        // 逐页向文件头部方向翻，拼出完整消息流（页是尾部优先收集的 → 反转拼接）。
        let mut collected: Vec<Vec<Msg>> = Vec::new();
        let mut cursor: Option<String> = None;
        let mut pages = 0;
        loop {
            let page = read_page(&conn, "ses_pg", 80, cursor.as_deref()).unwrap();
            assert!(!page.messages.is_empty());
            pages += 1;
            let done = !page.has_older;
            collected.push(page.messages);
            if done {
                assert!(page.cursor.is_none());
                break;
            }
            cursor = page.cursor;
            assert!(pages < 10, "翻页应在有限步内收敛");
        }
        let paged: Vec<Msg> = collected.into_iter().rev().flatten().collect();
        assert_eq!(paged.len(), full.len(), "翻页拼接应与全量读取条数一致");
        for (a, b) in paged.iter().zip(full.iter()) {
            assert_eq!(a.role, b.role);
            assert_eq!(first_text(a), first_text(b), "翻页拼接内容应与全量一致");
        }
    }

    #[test]
    fn opencode_tail_page_reports_older_and_cursor_lands_on_page_head() {
        let conn = test_db();
        seed_paging_session(&conn, "ses_tail", 30);
        let page = read_page(&conn, "ses_tail", 10, None).unwrap();
        assert!(page.has_older);
        assert_eq!(page.messages.len(), 10);
        assert_eq!(first_text(&page.messages[0]), "body-20");
        let (t, id) = parse_msg_cursor(page.cursor.as_deref().unwrap()).unwrap();
        assert_eq!(id, "msg_0020");
        assert_eq!(t, 1020);
        // 小会话一页装下：无更早、无游标。
        let small = read_page(&conn, "ses_tail", 100, None).unwrap();
        assert!(!small.has_older);
        assert!(small.cursor.is_none());
        assert_eq!(small.messages.len(), 30);
    }

    #[test]
    fn opencode_invalid_cursor_falls_back_to_tail() {
        let conn = test_db();
        seed_paging_session(&conn, "ses_cur", 5);
        for bad in ["opmsg:garbage", "bytes:123", "opmsg:"] {
            let page = read_page(&conn, "ses_cur", 3, Some(bad)).unwrap();
            assert_eq!(page.messages.len(), 3);
            assert_eq!(first_text(&page.messages[0]), "body-2");
        }
    }

    #[test]
    fn page_from_desc_rows_truncates_extra_and_formats_cursor() {
        // 倒序行（新→旧）：msg_5..msg_1，limit=3 → 页 = 5/4/3，游标落在 msg_2。
        let rows: Vec<(String, Value, i64)> = (1..=5i64)
            .rev()
            .map(|i| (format!("msg_{i}"), serde_json::json!({"i": i}), 1000 + i))
            .collect();
        let (page, has_older, cursor) = page_from_desc_rows(rows, 3);
        assert!(has_older);
        let ids: Vec<String> = page.iter().map(|(id, _, _)| id.clone()).collect();
        assert_eq!(ids, vec!["msg_3", "msg_4", "msg_5"], "反转后应为时间正序");
        // 游标 = 页内最老一条（msg_3）；被丢弃的 msg_2 由下一页按「严格早于 msg_3」完整取回。
        assert_eq!(cursor.as_deref(), Some("opmsg:1003:msg_3"));
        assert_eq!(parse_msg_cursor(&cursor.unwrap()).unwrap(), (1003, "msg_3"));
        // 恰好 limit 条 → 到头，无游标。
        let rows: Vec<(String, Value, i64)> = (1..=4i64)
            .rev()
            .map(|i| (format!("msg_{i}"), serde_json::json!({"i": i}), 1000 + i))
            .collect();
        let (page, has_older, cursor) = page_from_desc_rows(rows, 4);
        assert!(!has_older);
        assert!(cursor.is_none());
        assert_eq!(page.len(), 4);
    }
}
