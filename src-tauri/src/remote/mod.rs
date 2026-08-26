// 远程主机管理：Host 模型、hosts.json 持久化、连接注册表、Tauri 命令、resolve_source。

pub mod host_source;
pub mod ssh;

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::Manager;

use crate::agents::SessionSource;
use crate::types::{FileTreeEntry, HostConnectResult, TextFileContent};

/// 远程主机记录 —— 只需 ssh target（user@host 或别名）。
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Host {
    pub id: String,
    pub name: String,
    pub group: String,
    pub ssh_target: String,
    pub port: Option<u16>,
    pub agents: Vec<String>,
    pub last_seen: u64,
}

/// 已连接主机的注册表。
static CONNECTIONS: OnceLock<Mutex<HashMap<String, Arc<ssh::SshClient>>>> = OnceLock::new();

fn connections() -> &'static Mutex<HashMap<String, Arc<ssh::SshClient>>> {
    CONNECTIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 已解析的远程 agent CLI 二进制路径缓存（host_id → agent → 绝对路径）。
/// 连接时解析一次，后续 spawn 时直接用绝对路径，跳过昂贵的 rc_bootstrap。
static BIN_PATHS: OnceLock<Mutex<HashMap<String, HashMap<String, String>>>> = OnceLock::new();

fn bin_paths() -> &'static Mutex<HashMap<String, HashMap<String, String>>> {
    BIN_PATHS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 连接时解析所有探测到的 agent 的 CLI 二进制绝对路径并缓存。
/// 只需跑一次，后续 spawn 新终端/PTY 不再需要 rc_bootstrap。
/// 优先默认 PATH + 常见自定义安装目录（快，~100ms）；找不到才回退 rc_bootstrap
/// （conda init + activate 约 2s，只在少见布局下触发）。
pub fn resolve_agent_bins(host_id: &str, client: &ssh::SshClient, agents: &[String]) {
    let mut map = HashMap::new();
    for a in agents {
        let fast = format!(
            "command -v {a} 2>/dev/null || \
             for d in \"$HOME/.local/bin\" \"$HOME/.opencode/bin\" \"$HOME/.grok/bin\" \
                        \"$HOME/.codex/bin\" \"$HOME/.claude/local\" \"/usr/local/bin\" \"/usr/bin\"; do \
               [ -x \"$d/{a}\" ] && echo \"$d/{a}\" && break; \
             done"
        );
        let mut path = client.run(&fast).ok().map(|o| o.trim().to_string()).filter(|p| !p.is_empty());
        if path.is_none() {
            // 兜底：完整用户 shell 环境里找（慢）。
            let slow = format!(". ~/.profile 2>/dev/null; . ~/.bashrc 2>/dev/null; command -v {a}");
            path = client.run(&slow).ok().map(|o| o.trim().to_string()).filter(|p| !p.is_empty());
        }
        if let Some(p) = path {
            map.insert(a.clone(), p);
        }
    }
    if let Ok(mut m) = bin_paths().lock() {
        m.insert(host_id.to_string(), map);
    }
}

/// 返回已解析的远程 agent CLI 二进制路径（如 `/root/.opencode/bin/opencode`）。
/// 未缓存时返回 None，调用方回退到 rc_bootstrap + 裸命令名。
pub fn agent_bin(host_id: &str, agent: &str) -> Option<String> {
    bin_paths()
        .lock()
        .ok()?
        .get(host_id)?
        .get(agent)
        .cloned()
}

/// 已捕获的远程代理环境变量前缀缓存（host_id → `export http_proxy=...; ...`）。
/// 用户常用 `~/.bashrc` 里的代理让远程 CLI 走本机隧道，spawn 时必须带上，否则
/// 新终端里的 opencode 等连不上 API 端点。
static PROXY_ENV: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

fn proxy_env() -> &'static Mutex<HashMap<String, String>> {
    PROXY_ENV.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 连接时从用户 rc 环境捕获差异化变量（PATH、代理、API key 等一切用户自定义的 env），
/// 拼成 `export K=V; ...` 前缀缓存，供 spawn 命令注入。
/// 这样远程终端就像正常 ssh 登录一样拥有用户的完整 shell 环境，无需 app 针对性猜
/// 哪些变量重要（之前只抓了 proxy，不够通用）。
pub fn resolve_rc_env(host_id: &str, client: &ssh::SshClient) {
    // 注意：rc 可能把 $HOME/.local/bin 加进 PATH，那里常有叫 `env` 的脚本会遮蔽系统
    // /usr/bin/env，所以用 printenv（可靠）。
    let base = client.run("printenv | sort").unwrap_or_default();
    let full = client
        .run("PS1='$ '; . ~/.profile 2>/dev/null; . ~/.bashrc 2>/dev/null; printenv | sort")
        .unwrap_or_default();
    let base_map: HashMap<&str, &str> = base
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k, v))
        .collect();
    let mut exports = Vec::new();
    for line in full.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        if k.is_empty() || v.is_empty() {
            continue;
        }
        // 跳过 volatile 系统变量（每次会话不同）和不可导出的 meta 变量。
        if matches!(k, "SHLVL" | "PWD" | "OLDPWD" | "_" | "SHELL" | "BASH" | "BASH_ALIASES" | "BASH_ARGC" | "BASH_ARGV" | "BASH_CMDS" | "BASH_SOURCE" | "BASH_VERSINFO" | "BASH_VERSION" | "DIRSTACK" | "EUID" | "GROUPS" | "HOSTNAME" | "HOSTTYPE" | "IFS" | "LINENO" | "MACHTYPE" | "OPTERR" | "OPTIND" | "OSTYPE" | "PIPESTATUS" | "PPID" | "PS1" | "PS2" | "PS3" | "PS4" | "SECONDS" | "TMOUT" | "UID") {
            continue;
        }
        // 和默认 ssh 环境相同则跳过（用户没改过这个变量）。
        let base_val = base_map.get(k).copied().unwrap_or("");
        if v == base_val {
            continue;
        }
        exports.push(format!("{k}={}", shell_quote(v)));
    }
    if exports.is_empty() {
        return;
    }
    if let Ok(mut m) = proxy_env().lock() {
        m.insert(host_id.to_string(), exports.join("; "));
    }
}

/// spawn 前需要注入的用户环境前缀（`export A=B; export C=D; `）。
pub fn rc_env_prefix(host_id: &str) -> String {
    proxy_env()
        .lock()
        .ok()
        .and_then(|m| m.get(host_id).cloned())
        .map(|s| format!("{s}; "))
        .unwrap_or_default()
}

// ---- hosts.json 读写 ----

fn hosts_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    Ok(dir.join("hosts.json"))
}

fn load_hosts(app: &tauri::AppHandle) -> Result<Vec<Host>, String> {
    let path = hosts_path(app)?;
    if !path.exists() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(&path).map_err(|e| format!("读取 hosts.json 失败: {e}"))?;
    serde_json::from_str(&raw).map_err(|e| format!("解析 hosts.json 失败: {e}"))
}

fn save_hosts(app: &tauri::AppHandle, hosts: &[Host]) -> Result<(), String> {
    let path = hosts_path(app)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
    }
    let raw = serde_json::to_string_pretty(hosts).map_err(|e| e.to_string())?;
    fs::write(&path, &raw).map_err(|e| format!("写入 hosts.json 失败: {e}"))
}

// ---- Tauri 命令 ----

/// 列出所有已配置的主机。
#[tauri::command]
pub fn host_list(app: tauri::AppHandle) -> Result<Vec<Host>, String> {
    load_hosts(&app)
}

/// 添加或更新一个主机。返回更新后的完整列表。
#[tauri::command]
pub fn host_save(app: tauri::AppHandle, host: Host) -> Result<Vec<Host>, String> {
    let mut hosts = load_hosts(&app)?;
    if let Some(pos) = hosts.iter().position(|h| h.id == host.id) {
        hosts[pos] = host;
    } else {
        hosts.push(host);
    }
    save_hosts(&app, &hosts)?;
    Ok(hosts)
}

/// 删除一个主机（同时断开连接）。
#[tauri::command]
pub fn host_remove(app: tauri::AppHandle, host_id: String) -> Result<Vec<Host>, String> {
    host_disconnect_inner(&host_id);
    let hosts = load_hosts(&app)?;
    let hosts: Vec<Host> = hosts.into_iter().filter(|h| h.id != host_id).collect();
    save_hosts(&app, &hosts)?;
    Ok(hosts)
}

/// 连接到远程主机：ssh → ping → 返回版本信息。
/// 无需备 helper 二进制，纯 shell 命令即可工作。
#[tauri::command]
pub fn host_connect(app: tauri::AppHandle, host_id: String) -> Result<HostConnectResult, String> {
    let hosts = load_hosts(&app)?;
    let host = hosts
        .iter()
        .find(|h| h.id == host_id)
        .ok_or_else(|| "主机不存在".to_string())?
        .clone();

    host_disconnect_inner(&host.id);

    let client = ssh::SshClient::connect(&host.ssh_target, host.port)?;
    let client = Arc::new(client);

    // 探测远程可用 agent：文件型尝试列目录；opencode 尝试查库
    let mut agents = Vec::new();
    for name in &["claude", "codex", "grok", "kimicode", "pi", "agy", "opencode"] {
        if *name == "opencode" {
            let db = "${XDG_DATA_HOME:-$HOME/.local/share}/opencode/opencode.db";
            if let Ok(out) = client.run(&format!("test -f {db} && echo ok")) {
                if out.trim() == "ok" {
                    agents.push(name.to_string());
                }
            }
            continue;
        }
        let root = agent_root(name);
        if !root.is_empty() {
            if let Ok(out) = client.run(&format!("ls -d \"{root}\"/*/ 2>/dev/null | head -1")) {
                if !out.trim().is_empty() {
                    agents.push(name.to_string());
                }
            }
        }
    }
    // 更新主机记录的 agent 列表 + last_seen
    {
        let mut hosts = load_hosts(&app)?;
        if let Some(h) = hosts.iter_mut().find(|h| h.id == host.id) {
            h.agents = agents.clone();
            h.last_seen = crate::util::now_millis();
            let _ = save_hosts(&app, &hosts);
        }
    }

    // 解析所有已探测 agent 的 CLI 绝对路径并缓存 —— spawn 新终端时直接复用，
    // 不再每次跑昂贵的 rc_bootstrap（conda init + activate 约 1.9s）。
    resolve_agent_bins(&host.id, client.as_ref(), &agents);
    // 捕获用户 rc 环境的差异化变量（PATH / 代理 / API key 等），spawn 新终端时注入。
    resolve_rc_env(&host.id, client.as_ref());

    connections()
        .lock()
        .map_err(|e| e.to_string())?
        .insert(host.id, client);
    Ok(HostConnectResult { version: "shell".to_string(), agents })
}

/// 断开远程主机。
#[tauri::command]
pub fn host_disconnect(host_id: String) {
    host_disconnect_inner(&host_id);
}

fn host_disconnect_inner(host_id: &str) {
    let removed = connections()
        .lock()
        .ok()
        .and_then(|mut m| m.remove(host_id));
    drop(removed);
}

/// 返回已连接主机的 ssh target（用于 PTY 中构造 ssh 命令）。
pub fn host_target(host_id: &str) -> Result<String, String> {
    let conns = connections().lock().map_err(|e| e.to_string())?;
    let conn = conns
        .get(host_id)
        .ok_or_else(|| format!("主机 {host_id} 未连接"))?;
    Ok(conn.target().to_string())
}

fn agent_root(agent: &str) -> &'static str {
    match agent {
        "claude" => "$HOME/.claude/projects",
        "codex" => "$HOME/.codex/sessions",
        "grok" => "${GROK_HOME:-$HOME/.grok}/sessions",
        "kimi" | "kimicode" => "$HOME/.kimicode/projects",
        "pi" => "$HOME/.pi/sessions",
        "agy" => "$HOME/.gemini/antigravity-cli/brain",
        _ => "",
    }
}

// ---- resolve_source 路由 ----

/// 根据 host 参数返回对应的 SessionSource。host 为空 / None 表示本地。
pub fn resolve_source(host: Option<&str>, agent: &str) -> Result<Box<dyn SessionSource>, String> {
    match host {
        Some(h) if !h.is_empty() => host_source(h, agent),
        _ => crate::agents::source(agent),
    }
}

/// 从已连接的主机获取 HostSource。
pub fn host_source(host_id: &str, agent: &str) -> Result<Box<dyn SessionSource>, String> {
    let conns = connections().lock().map_err(|e| e.to_string())?;
    let conn = conns
        .get(host_id)
        .ok_or_else(|| format!("主机 {host_id} 未连接"))?;
    Ok(Box::new(host_source::HostSource::new(
        Arc::clone(conn),
        agent.to_string(),
    )))
}

// ---- 远程搜索 / 回收站 / 其它辅助 ----

/// 远程搜索（通过 shell grep 查找 + 本地解析）。
pub fn remote_search(
    host_id: &str,
    agent: &str,
    query: &str,
    project_key: Option<&str>,
    _scope: Option<&str>,
) -> Result<Vec<crate::types::SearchHit>, String> {
    let conns = connections().lock().map_err(|e| e.to_string())?;
    let conn = conns
        .get(host_id)
        .ok_or_else(|| format!("主机 {host_id} 未连接"))?;

    // opencode：SQL 库，用 instr(lower(...)) 找命中会话（与本地 contains_text 一致）
    if agent == "opencode" {
        let db = "${XDG_DATA_HOME:-$HOME/.local/share}/opencode/opencode.db";
        let q = query.to_lowercase();
        let pk = project_key.unwrap_or("");
        let sql = format!(
            "SELECT {cols} FROM session s \
             WHERE s.parent_id IS NULL \
               AND s.project_id = {pk} \
               AND instr(lower(s.title || ' ' || s.slug), {q}) > 0 \
             ORDER BY s.time_updated DESC LIMIT 200",
            cols = crate::agents::opencode::SESSION_COLS,
            pk = sql_str(pk),
            q = sql_str(&q),
        );
        let rows = conn.sqlite(db, &sql)?;
        let mut hits = Vec::new();
        for row in rows {
            let id = row_str(&row, "id").unwrap_or("").to_string();
            let meta = crate::agents::opencode::session_meta_from_cols(
                id.clone(),
                row_str(&row, "slug").unwrap_or("").to_string(),
                row_str(&row, "title").unwrap_or("").to_string(),
                row_str(&row, "directory").unwrap_or("").to_string(),
                row_i64(&row, "time_created"),
                row_i64(&row, "time_updated"),
                row.get("time_archived").and_then(Value::as_i64),
                row_i64(&row, "message_count"),
                row_i64(&row, "size"),
            );
            hits.push(crate::types::SearchHit {
                project_key: pk.to_string(),
                project_display: project_key.unwrap_or("").to_string(),
                session: meta,
                matched_field: "text".to_string(),
                snippet: String::new(),
                match_msg_index: None,
                match_msg_uuid: None,
                pi_leaf_id: None,
            });
        }
        return Ok(hits);
    }

    let root = agent_root(agent);
    if root.is_empty() {
        return Err("此 agent 暂不支持远程搜索".to_string());
    }
    let dir = match project_key {
        Some(pk) => format!("{root}/{pk}"),
        None => root.to_string(),
    };
    // grep 搜索所有 .jsonl（大小写不敏感，只返回文件名）
    let grep_cmd = format!("grep -ril --include='*.jsonl' {} {dir} 2>/dev/null | head -200", shell_quote(query));
    let out = conn.run(&grep_cmd)?;
    let mut hits = Vec::new();
    for line in out.lines() {
        let path = line.trim();
        if path.is_empty() {
            continue;
        }
        // 提取 id（文件名去 .jsonl）
        let id = path.rsplit('/').next()
            .unwrap_or("")
            .trim_end_matches(".jsonl")
            .to_string();
        // 远程 cat 文件到本地临时文件，解析 search hit
        // 简化：返回基本命中信息，前端打开后精确匹配
        let file_name = format!("{id}.jsonl");
        // 获取 mtime 和 size（远程自适配 GNU/BSD stat）
        let pq = shell_quote(path);
        let stat_cmd = format!("stat -c '%Y\\t%s' {pq} 2>/dev/null || stat -f '%m\\t%z' {pq} 2>/dev/null");
        let stat_out = conn.run(&stat_cmd).unwrap_or_default();
        let parts: Vec<&str> = stat_out.trim().split('\t').collect();
        let mtime = parts.first().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0) * 1000;
        let size = parts.get(1).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        hits.push(crate::types::SearchHit {
            project_key: project_key.unwrap_or("").to_string(),
            project_display: project_key.unwrap_or("").to_string(),
            session: crate::types::SessionMeta {
                id,
                file_name,
                path: path.to_string(),
                title: String::new(),
                cwd: None,
                created: None,
                modified: mtime,
                size,
                message_count: 0,
                pi_branch_count: None,
                pi_entry_count: None,
                codex_app_list_rank: None,
                codex_app_list_scanned: 0,
                codex_app_first_page_size: 0,
                codex_app_first_page_position: 0,
                codex_internal: false,
                codex_archived: false,
            },
            matched_field: "text".to_string(),
            snippet: String::new(),
            match_msg_index: None,
            match_msg_uuid: None,
            pi_leaf_id: None,
        });
    }
    hits.sort_by_key(|h| std::cmp::Reverse(h.session.modified));
    Ok(hits)
}

/// 远程回收站操作（软删 / 列出 / 恢复 / 永久删除 / 清空）。
/// 回收站目录：`~/.claude/.session-viewer-trash/`。
pub fn remote_trash_exec(host_id: &str, method: &str, trash_file: &str, _extra: &str) -> Result<(), String> {
    let conns = connections().lock().map_err(|e| e.to_string())?;
    let conn = conns
        .get(host_id)
        .ok_or_else(|| format!("主机 {host_id} 未连接"))?;
    let trash_dir = "$HOME/.claude/.session-viewer-trash";
    match method {
        "soft_delete" => {
            let p = shell_quote(trash_file);
            conn.run_ok(&format!("mkdir -p {trash_dir} && mv {p} {trash_dir}/"))?;
        }
        "restore" => {
            // 读取 meta 文件获取原路径
            let base = trash_file.trim_end_matches(".meta");
            let meta_path = shell_quote(&format!("{trash_dir}/{base}.meta"));
            let meta = conn.run(&format!("cat {meta_path} 2>/dev/null"))?;
            let meta: Value = serde_json::from_str(meta.trim()).map_err(|_| "远程 meta 缺失".to_string())?;
            let original = meta.get("originalPath").and_then(Value::as_str).ok_or("meta 缺 originalPath")?;
            let data = format!("{trash_dir}/{base}.jsonl");
            let d = shell_quote(&data);
            let o = shell_quote(original);
            let parent = shell_quote(original.rsplit('/').next().unwrap_or("."));
            let meta_rm = shell_quote(&format!("{trash_dir}/{base}.meta"));
            conn.run_ok(&format!("mkdir -p {parent} && mv {d} {o} && rm -f {meta_rm}"))?;
        }
        "permanent_delete" => {
            let p = shell_quote(trash_file);
            conn.run_ok(&format!("rm -f {p}"))?;
        }
        "empty" => {
            conn.run_ok(&format!("rm -rf {trash_dir}/*"))?;
        }
        _ => return Err("未知回收站操作".to_string()),
    }
    Ok(())
}

/// 列出远程回收站。
pub fn remote_trash_list(host_id: &str) -> Result<Vec<crate::types::TrashItem>, String> {
    let conns = connections().lock().map_err(|e| e.to_string())?;
    let conn = conns
        .get(host_id)
        .ok_or_else(|| format!("主机 {host_id} 未连接"))?;
    let trash_dir = "$HOME/.claude/.session-viewer-trash";
    // 列出回收站目录中的 .jsonl 文件 + meta 文件
    let out = conn.run(&format!("ls -1 {trash_dir}/*.jsonl 2>/dev/null; ls -1 {trash_dir}/*.meta 2>/dev/null"))?;
    let mut items = Vec::new();
    for line in out.lines() {
        let line = line.trim();
        if line.is_empty() { continue; }
        if line.ends_with(".meta") {
            // 读取 meta 获取原始信息
            let lq = shell_quote(line);
            let meta = conn.run(&format!("cat {lq} 2>/dev/null")).unwrap_or_default();
            if let Ok(m) = serde_json::from_str::<Value>(&meta) {
                let agent = m.get("agent").and_then(Value::as_str).unwrap_or("claude").to_string();
                let original_path = m.get("originalPath").and_then(Value::as_str).unwrap_or("").to_string();
                let project_label = m.get("projectLabel").and_then(Value::as_str).unwrap_or("").to_string();
                // 找对应的 .jsonl 文件
                let base = line.trim_end_matches(".meta");
                let data_file = format!("{base}.jsonl");
                let dq = shell_quote(&data_file);
                let stat_cmd = if cfg!(target_os = "macos") {
                    format!("stat -f '%m\\t%z' {dq} 2>/dev/null")
                } else {
                    format!("stat -c '%Y\\t%s' {dq} 2>/dev/null")
                };
                let stat_out = conn.run(&stat_cmd).unwrap_or_default();
                let parts: Vec<&str> = stat_out.trim().split('\t').collect();
                let size = parts.get(1).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
                let id = base.rsplit('/').next().unwrap_or("").to_string();
                items.push(crate::types::TrashItem {
                    trash_file: id,
                    agent,
                    project_label,
                    original_path,
                    trash_path: data_file,
                    deleted_at: 0,
                    title: String::new(),
                    size,
                });
            }
        }
    }
    items.sort_by_key(|item| std::cmp::Reverse(item.deleted_at));
    Ok(items)
}

// ---- 远程检查目录 ----

pub fn remote_check_dir(host_id: &str, path: &str) -> Result<bool, String> {
    let conns = connections().lock().map_err(|e| e.to_string())?;
    let conn = conns
        .get(host_id)
        .ok_or_else(|| format!("主机 {host_id} 未连接"))?;
    let pq = shell_quote(path);
    let out = conn.run(&format!("test -d {pq} && echo ok"))?;
    Ok(out.trim() == "ok")
}

fn connected_client(host_id: &str) -> Result<Arc<ssh::SshClient>, String> {
    connections()
        .lock()
        .map_err(|e| e.to_string())?
        .get(host_id)
        .cloned()
        .ok_or_else(|| format!("主机 {host_id} 未连接"))
}

/// 远程目录内容（子目录 + 文件），用于服务器文件夹浏览器。
pub fn remote_list_dir(host_id: &str, path: &str) -> Result<Vec<crate::types::RemoteDirEntry>, String> {
    let conn = connected_client(host_id)?;
    let pq = shell_quote(path);
    let out = conn.run(&format!("ls -1ap {pq} 2>/dev/null"))?;
    let mut entries = Vec::new();
    for line in out.lines() {
        let line = line.trim();
        if line.is_empty() || line == "." || line == ".." {
            continue;
        }
        let is_dir = line.ends_with('/');
        let name = line.trim_end_matches('/').to_string();
        if name.is_empty() {
            continue;
        }
        entries.push(crate::types::RemoteDirEntry { name, is_dir });
    }
    entries.sort_by_key(|e| !e.is_dir);
    Ok(entries)
}

/// 远程目录列举（带 size / mtime），供文件浏览器用。单次 SSH 往返：`find` 列直接子项，
/// shell 循环逐项 `stat`（GNU `-c` 与 BSD `-f` 兼容），以 TAB 分隔输出后解析。
pub fn remote_list_dir_detailed(
    host_id: &str,
    path: &str,
    max_entries: usize,
) -> Result<Vec<FileTreeEntry>, String> {
    let conn = connected_client(host_id)?;
    let pq = shell_quote(path);
    let script = format!(
        "find {pq} -maxdepth 1 -mindepth 1 | while IFS= read -r f; do \
         b=${{f##*/}}; \
         if [ -d \"$f\" ]; then t=dir; else t=file; fi; \
         sz=$(stat -c %s \"$f\" 2>/dev/null || stat -f %z \"$f\"); \
         mt=$(stat -c %Y \"$f\" 2>/dev/null || stat -f %m \"$f\"); \
         printf '%s\\t%s\\t%s\\t%s\\n' \"$b\" \"$t\" \"$sz\" \"$mt\"; \
         done"
    );
    let out = conn.run(&script)?;
    let mut entries = Vec::new();
    for line in out.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let mut parts = line.splitn(4, '\t');
        let (name, kind, size, mtime) = (
            parts.next().unwrap_or(""),
            parts.next().unwrap_or(""),
            parts.next().unwrap_or("0"),
            parts.next().unwrap_or("0"),
        );
        if name.is_empty() {
            continue;
        }
        entries.push(FileTreeEntry {
            name: name.to_string(),
            rel_path: name.to_string(),
            is_dir: kind == "dir",
            size: size.parse().unwrap_or(0),
            mtime_ms: mtime.parse::<u64>().unwrap_or(0) * 1000,
        });
        if entries.len() >= max_entries {
            break;
        }
    }
    entries.sort_by(|a, b| match (a.is_dir, b.is_dir) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
    });
    Ok(entries)
}

/// 远程文本文件读取（SSH `cat`），超 `max_bytes` 用 `head -c` 截断。首 8KB 检出 NUL 判定
/// 为二进制（不可文本预览）。
pub fn remote_read_text_file(
    host_id: &str,
    path: &str,
    max_bytes: usize,
) -> Result<TextFileContent, String> {
    let conn = connected_client(host_id)?;
    let pq = shell_quote(path);
    let size_cmd = format!("stat -c %s {pq} 2>/dev/null || stat -f %z {pq}");
    let size = conn
        .run(&size_cmd)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let body = conn.run(&format!("head -c {max_bytes} {pq}"))?;
    let binary = body.bytes().take(8192).any(|b| b == 0);
    Ok(TextFileContent {
        content: body,
        truncated: size > max_bytes as u64,
        binary,
    })
}

/// 远程目录下的 JSONL 会话统计（count, last_mtime_ms）。书签目录用。
pub fn remote_dir_stats(host_id: &str, path: &str) -> Result<(usize, u64), String> {
    let conn = connected_client(host_id)?;
    let pq = shell_quote(path);
    let out = conn.run(&format!("find {pq} -maxdepth 4 -name '*.jsonl' 2>/dev/null"))?;
    let mut count = 0usize;
    let mut last = 0u64;
    for f in out.lines() {
        let f = f.trim();
        if f.is_empty() {
            continue;
        }
        count += 1;
        let fq = shell_quote(f);
        let mt = conn
            .run(&format!("stat -c '%Y' {fq} 2>/dev/null || stat -f '%m' {fq} 2>/dev/null"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        if mt > last {
            last = mt;
        }
    }
    Ok((count, last * 1000))
}

/// 远程书签目录下的会话列表（`bookmark:<path>` key 用），按 mtime 倒序分页。
pub fn remote_list_sessions_in_dir(
    host_id: &str,
    path: &str,
    offset: usize,
    limit: usize,
) -> Result<crate::types::SessionPage, String> {
    let conn = connected_client(host_id)?;
    let pq = shell_quote(path);
    let out = conn.run(&format!("find {pq} -maxdepth 4 -name '*.jsonl' 2>/dev/null"))?;
    let mut files: Vec<(String, u64, u64)> = Vec::new(); // (path, mtime_ms, size)
    for f in out.lines() {
        let f = f.trim();
        if f.is_empty() {
            continue;
        }
        let fq = shell_quote(f);
        let stat = conn
            .run(&format!("stat -c '%Y\\t%s' {fq} 2>/dev/null || stat -f '%m\\t%z' {fq} 2>/dev/null"))
            .unwrap_or_default();
        let sp: Vec<&str> = stat.trim().split('\t').collect();
        let mt = sp
            .first()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0)
            * 1000;
        let size = sp.get(1).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        files.push((f.to_string(), mt, size));
    }
    files.sort_by_key(|b| std::cmp::Reverse(b.1));
    let total = files.len();
    let page = files
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|(fp, mt, size)| {
            let file_name = fp
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_string();
            let id = file_name.trim_end_matches(".jsonl").to_string();
            crate::types::SessionMeta {
                id,
                file_name: file_name.clone(),
                path: fp,
                title: file_name.trim_end_matches(".jsonl").to_string(),
                cwd: Some(path.to_string()),
                created: None,
                modified: mt,
                size,
                message_count: 0,
                pi_branch_count: None,
                pi_entry_count: None,
                codex_app_list_rank: None,
                codex_app_list_scanned: 0,
                codex_app_first_page_size: 0,
                codex_app_first_page_position: 0,
                codex_internal: false,
                codex_archived: false,
            }
        })
        .collect();
    Ok(crate::types::SessionPage { total, sessions: page })
}

/// POSIX shell 单引号转义。
pub fn posix_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// 远程非交互 shell（`sh -lc`）不会自动 source `~/.bashrc`——`~/.profile` 里通常只在
/// `$BASH` 下才 source 它。用户自定义安装的 agent CLI（如 opencode 装在
/// `~/.opencode/bin`，PATH 加在 `.bashrc`）因此找不到。spawn 交互式 CLI 前先显式加载
/// 用户的 rc 环境。数据读取类命令（find/sqlite3 等）不需要，别加。
pub fn rc_bootstrap() -> &'static str {
    ". ~/.profile 2>/dev/null; . ~/.bashrc 2>/dev/null;"
}

fn shell_quote(s: &str) -> String {
    posix_quote(s)
}

/// 断开全部连接（应用退出时调用）。
pub fn disconnect_all() {
    if let Some(m) = CONNECTIONS.get() {
        if let Ok(mut map) = m.lock() {
            map.clear();
        }
    }
}

/// sqlite3 -json 行 helpers（避免在 mod.rs 中直接使用 serde_json::Value 的冗长访问）。
fn row_str<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str)
}
fn row_i64(row: &Value, key: &str) -> i64 {
    row.get(key)
        .and_then(Value::as_i64)
        .unwrap_or_else(|| row.get(key).and_then(Value::as_u64).unwrap_or(0) as i64)
}

/// SQL 字符串字面量（单引号转义 + 包裹）。
fn sql_str(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}