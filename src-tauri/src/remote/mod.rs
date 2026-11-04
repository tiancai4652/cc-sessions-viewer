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
    if is_win(client) {
        // Windows 上环境是系统级，新 ssh 会话自然继承，不需要 rc 注入。
        return;
    }
    // 注意：rc 可能把 $HOME/.local/bin 加进 PATH，那里常有叫 `env` 的脚本会遮蔽系统
    // /usr/bin/env，所以用 printenv（可靠）。
    let base = client.run("printenv | sort").unwrap_or_default();
    let full = client
        .run("PS1='$ '; . ~/.profile 2>/dev/null; . ~/.bashrc 2>/dev/null; printenv | sort")
        .unwrap_or_default();
    let base_map: HashMap<&str, &str> = base
        .lines()
        .filter_map(|l| l.split_once('='))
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
pub async fn host_connect(app: tauri::AppHandle, host_id: String) -> Result<HostConnectResult, String> {
    // 连接要在主线程外跑：ssh 连接 + 探测 7 个 agent 是多次网络往返，
    // 同步执行会卡死 UI。丢到后台线程。
    tauri::async_runtime::spawn_blocking(move || host_connect_sync(app, host_id))
        .await
        .map_err(|e| format!("连接线程失败: {e}"))?
}

fn host_connect_sync(app: tauri::AppHandle, host_id: String) -> Result<HostConnectResult, String> {
    let hosts = load_hosts(&app)?;
    let host = hosts
        .iter()
        .find(|h| h.id == host_id)
        .ok_or_else(|| "主机不存在".to_string())?
        .clone();

    host_disconnect_inner(&host.id);

    let client = ssh::SshClient::connect(&host.ssh_target, host.port)?;
    let client = Arc::new(client);

    // 一次往返探测全部 agent（目录/db 存在性）+ 各自 CLI 二进制路径。
    let (agents, bins) = probe_agents_and_bins(&client)?;

    // 更新主机记录的 agent 列表 + last_seen
    {
        let mut hosts = load_hosts(&app)?;
        if let Some(h) = hosts.iter_mut().find(|h| h.id == host.id) {
            h.agents = agents.clone();
            h.last_seen = crate::util::now_millis();
            let _ = save_hosts(&app, &hosts);
        }
    }

    // 缓存已解析的 agent CLI 绝对路径 —— spawn 新终端时直接复用。
    if let Ok(mut m) = bin_paths().lock() {
        m.insert(host.id.clone(), bins);
    }
    // Windows 上环境是系统级，无需 rc 注入；POSIX 才需要捕获差异化变量。
    if !is_win(&client) {
        resolve_rc_env(&host.id, client.as_ref());
    }

    connections()
        .lock()
        .map_err(|e| e.to_string())?
        .insert(host.id, client);
    Ok(HostConnectResult { version: "shell".to_string(), agents })
}

/// 一次 ssh 往返探测所有 agent：目录/db 存在性 + 各自 CLI 二进制路径。
/// 返回 `(agents, bins)`，每行输出 `agent|bin`，bin 可能为空。
fn probe_agents_and_bins(
    client: &ssh::SshClient,
) -> Result<(Vec<String>, HashMap<String, String>), String> {
    let win = is_win(client);
    let script = if win {
        let mut parts = vec!["$defs = @(".to_string()];
        let defs = [
            ("claude", 1u8), ("codex", 1u8), ("grok", 1u8), ("kimicode", 1u8),
            ("pi", 1u8), ("agy", 1u8), ("opencode", 0u8),
        ];
        for (i, (a, kind)) in defs.iter().enumerate() {
            let root = if *a == "opencode" { opencode_db_expr(true) } else { agent_root(a, true) };
            // PS 5.1 不允许数组内尾随逗号 → 最后一项不加逗号。
            let comma = if i + 1 == defs.len() { "" } else { "," };
            parts.push(format!("  @('{a}', \"{root}\", {kind}){comma}"));
        }
        parts.push(")".to_string());
        parts.push("foreach ($d in $defs) {".to_string());
        parts.push("  $a = $d[0]; $p = $d[1]".to_string());
        parts.push("  $exists = if ($d[2] -eq 1) { Test-Path -LiteralPath $p -PathType Container } else { Test-Path -LiteralPath $p -PathType Leaf }".to_string());
        parts.push("  if ($exists) { $bin = (Get-Command $a -ErrorAction SilentlyContinue).Source; \"$a|$bin\" }".to_string());
        parts.push("}".to_string());
        parts.join("\n")
    } else {
        "for a in claude codex grok kimicode pi agy; do\n\
           case \"$a\" in\n\
             claude) p=\"$HOME/.claude/projects\";; codex) p=\"$HOME/.codex/sessions\";;\n\
             grok) p=\"${GROK_HOME:-$HOME/.grok}/sessions\";; kimicode) p=\"$HOME/.kimicode/projects\";;\n\
             pi) p=\"$HOME/.pi/sessions\";; agy) p=\"$HOME/.gemini/antigravity-cli/brain\";;\n\
           esac\n\
           if [ -d \"$p\" ]; then b=$(command -v \"$a\" 2>/dev/null); printf '%s|%s\\n' \"$a\" \"$b\"; fi\n\
         done\n\
         p=\"${XDG_DATA_HOME:-$HOME/.local/share}/opencode/opencode.db\"\n\
         if [ -f \"$p\" ]; then b=$(command -v opencode 2>/dev/null); printf 'opencode|%s\\n' \"$b\"; fi"
            .to_string()
    };
    let out = client.run(&script)?;
    let mut agents = Vec::new();
    let mut bins = HashMap::new();
    for line in out.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((a, b)) = line.split_once('|') else { continue; };
        agents.push(a.to_string());
        if !b.is_empty() {
            bins.insert(a.to_string(), b.to_string());
        }
    }
    Ok((agents, bins))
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

/// 探测 Tailscale 网络里的设备（排除本机），用于一键添加远程主机。
/// 异步执行：内部要跑 tailscale CLI + 逐设备 ssh 探测（每设备最多几秒），
/// 若在主线程会卡死 UI，所以丢到后台线程。
/// 返回空 devices = 本机没跑 Tailscale 或 CLI 不可用。
#[tauri::command]
pub async fn tailscale_scan() -> Result<crate::types::TailscaleScanResult, String> {
    tauri::async_runtime::spawn_blocking(tailscale_scan_sync)
        .await
        .map_err(|e| format!("扫描线程失败: {e}"))?
}

fn tailscale_scan_sync() -> Result<crate::types::TailscaleScanResult, String> {
    let local_username = get_local_username();
    let Some(bin) = tailscale_bin() else {
        return Ok(crate::types::TailscaleScanResult {
            local_username,
            devices: Vec::new(),
        });
    };
    let out = std::process::Command::new(&bin)
        .arg("status")
        .arg("--json")
        .output()
        .map_err(|e| format!("tailscale 执行失败: {e}"))?;
    if !out.status.success() {
        return Ok(crate::types::TailscaleScanResult {
            local_username,
            devices: Vec::new(),
        });
    }
    let raw = String::from_utf8_lossy(&out.stdout);
    let v: Value = serde_json::from_str(&raw).map_err(|e| format!("tailscale 结果解析失败: {e}"))?;
    let self_id = v
        .get("Self")
        .and_then(|s| s.get("ID"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let mut raw_peers: Vec<(String, String, String, String, bool)> = Vec::new();
    if let Some(peers) = v.get("Peer").and_then(Value::as_object) {
        for p in peers.values() {
            if p.get("ID").and_then(Value::as_str) == Some(self_id) {
                continue;
            }
            let host_name = p
                .get("HostName")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let dns_name = p
                .get("DNSName")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim_end_matches('.')
                .to_string();
            let os = p.get("OS").and_then(Value::as_str).unwrap_or("").to_string();
            let ip = p
                .get("TailscaleIPs")
                .and_then(|a| a.as_array())
                .and_then(|a| a.first())
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let online = p.get("Online").and_then(Value::as_bool).unwrap_or(false);
            // 先把 peer 元数据收集，探测后面并行做（避免在多线程里持有 json 引用）。
            raw_peers.push((host_name, dns_name, os, ip, online));
        }
    }
    // 并行探测：每台在线设备各自 ssh 探测（线程池，互不阻塞）。
    let n = raw_peers.len();
    let results: std::sync::Mutex<Vec<Option<(bool, String)>>> = std::sync::Mutex::new(vec![None; n]);
    std::thread::scope(|s| {
        for (i, (_, _dns_name, os, ip, online)) in raw_peers.iter().enumerate() {
            if !*online {
                continue;
            }
            let ip = ip.clone();
            let os = os.clone();
            let lu = local_username.clone();
            let results = &results;
            s.spawn(move || {
                let mut probed = String::new();
                if !lu.is_empty() && probe_ssh(&lu, &ip) {
                    probed = lu;
                } else if os.eq_ignore_ascii_case("windows") {
                    for alt in ["administrator", "Administrator", "admin"] {
                        if probe_ssh(alt, &ip) {
                            probed = alt.to_string();
                            break;
                        }
                    }
                }
                if let Ok(mut r) = results.lock() {
                    r[i] = Some((!probed.is_empty(), probed));
                }
            });
        }
    });
    let results = results.into_inner().unwrap_or_else(|_| vec![None; n]);
    let mut devices = Vec::with_capacity(n);
    for (i, (host_name, dns_name, os, ip, online)) in raw_peers.into_iter().enumerate() {
        let (ssh_ready, probed_username) = match &results[i] {
            Some((r, u)) => (*r, u.clone()),
            None => (false, String::new()),
        };
        devices.push(crate::types::TailscaleDevice {
            host_name,
            dns_name,
            os,
            ip,
            online,
            ssh_ready,
            probed_username,
        });
    }
    Ok(crate::types::TailscaleScanResult {
        local_username,
        devices,
    })
}

/// 用指定用户名对主机做一次快速 ssh 探测（BatchMode=yes，3 秒超时）。
/// 返回 true = 该用户名存在且密钥可用（host key 也已接受）。
fn probe_ssh(username: &str, host: &str) -> bool {
    let status = std::process::Command::new("ssh")
        .arg("-o")
        .arg("BatchMode=yes")
        .arg("-o")
        .arg("StrictHostKeyChecking=accept-new")
        .arg("-o")
        .arg("ConnectTimeout=3")
        .arg(format!("{username}@{host}"))
        .arg("echo")
        .arg("ok")
        .stdin(std::process::Stdio::null())
        .status();
    match status {
        Ok(s) => s.success(),
        Err(_) => false,
    }
}

fn get_local_username() -> String {
    std::process::Command::new("whoami")
        .output()
        .ok()
        .and_then(|o| {
            if o.status.success() {
                Some(String::from_utf8_lossy(&o.stdout).trim().to_string())
            } else {
                None
            }
        })
        .unwrap_or_default()
}

/// 定位 tailscale CLI：先 macOS 官方 App 内置路径，再 PATH。
fn tailscale_bin() -> Option<PathBuf> {
    for c in [
        PathBuf::from("/Applications/Tailscale.app/Contents/MacOS/Tailscale"),
        PathBuf::from("/usr/local/bin/tailscale"),
    ] {
        if c.is_file() {
            return Some(c);
        }
    }
    let mut cmd = std::process::Command::new("sh");
    cmd.arg("-lc").arg("command -v tailscale 2>/dev/null");
    if let Ok(out) = cmd.output() {
        if out.status.success() {
            let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !p.is_empty() {
                return Some(PathBuf::from(p));
            }
        }
    }
    None
}

/// 返回已连接主机的 ssh target（用于 PTY 中构造 ssh 命令）。
pub fn host_target(host_id: &str) -> Result<String, String> {
    let conns = connections().lock().map_err(|e| e.to_string())?;
    let conn = conns
        .get(host_id)
        .ok_or_else(|| format!("主机 {host_id} 未连接"))?;
    Ok(conn.target().to_string())
}

fn agent_root(agent: &str, win: bool) -> &'static str {
    if win {
        match agent {
            "claude" => "$env:USERPROFILE\\.claude\\projects",
            "codex" => "$env:USERPROFILE\\.codex\\sessions",
            "grok" => "$env:USERPROFILE\\.grok\\sessions",
            "kimi" | "kimicode" => "$env:USERPROFILE\\.kimicode\\projects",
            "pi" => "$env:USERPROFILE\\.pi\\sessions",
            "agy" => "$env:USERPROFILE\\.gemini\\antigravity-cli\\brain",
            _ => "",
        }
    } else {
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
}

/// opencode 远程库路径表达式（按方言）。
/// opencode 跨平台强制类 XDG 路径：Windows 上也在 `$env:USERPROFILE\.local\share`。
fn opencode_db_expr(win: bool) -> &'static str {
    if win {
        "$env:USERPROFILE\\.local\\share\\opencode\\opencode.db"
    } else {
        "${XDG_DATA_HOME:-$HOME/.local/share}/opencode/opencode.db"
    }
}

/// 判断连接方言是否为 Windows PowerShell。
fn is_win(client: &ssh::SshClient) -> bool {
    client.dialect() == ssh::Dialect::Windows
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
    let win = is_win(conn);

    // opencode：SQL 库，用 instr(lower(...)) 找命中会话（与本地 contains_text 一致）
    if agent == "opencode" {
        let db = opencode_db_expr(win);
        let q = query.to_lowercase();
        let pk = project_key.unwrap_or("");
        // 与 list_sessions 同一收养语义：伪项目按目录过滤 global 会话；
        // 真实项目并入同目录的 global 会话（查不到 project 行则只按 project_id）。
        let gid = crate::agents::opencode::GLOBAL_PROJECT_ID;
        let scope = if let Some(dir) = crate::agents::opencode::global_dir_of(pk) {
            format!(
                "(s.project_id = {pk} OR (s.project_id = '{gid}' AND s.directory = {dir}))",
                pk = sql_str(pk),
                gid = sql_str(gid),
                dir = sql_str(dir),
            )
        } else {
            let wt = conn
                .sqlite(
                    db,
                    &format!("SELECT worktree FROM project WHERE id = {}", sql_str(pk)),
                )?
                .first()
                .and_then(|r| row_str(r, "worktree").map(str::to_string))
                .unwrap_or_default();
            if wt.is_empty() {
                format!("s.project_id = {}", sql_str(pk))
            } else {
                format!(
                    "(s.project_id = {pk} OR (s.project_id = '{gid}' AND s.directory = {wt}))",
                    pk = sql_str(pk),
                    gid = sql_str(gid),
                    wt = sql_str(&wt),
                )
            }
        };
        let sql = format!(
            "SELECT {cols} FROM session s \
             WHERE s.parent_id IS NULL \
               AND {scope} \
               AND instr(lower(s.title || ' ' || s.slug), {q}) > 0 \
             ORDER BY s.time_updated DESC LIMIT 200",
            cols = crate::agents::opencode::SESSION_COLS,
            scope = scope,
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

    let root = agent_root(agent, win);
    if root.is_empty() {
        return Err("此 agent 暂不支持远程搜索".to_string());
    }
    // dir 直接用含变量的表达式，脚本内让远端 shell 展开（省一次 echo 往返）。
    let dir = match project_key {
        Some(pk) => format!("{root}/{pk}"),
        None => root.to_string(),
    };
    // 搜索所有 .jsonl（大小写不敏感），一次往返返回 `path\tmtime_s\tsize` 每行。
    let out = if win {
        conn.run(&format!(
            "Get-ChildItem -Path \"{dir}\" -Recurse -File -Filter '*.jsonl' -ErrorAction SilentlyContinue | \
             Select-String -Pattern {} -SimpleMatch -List | \
             Select-Object -First 200 | % {{ \
               $i = Get-Item -LiteralPath $_.Path; \
               \"{{0}}`t{{1}}`t{{2}}\" -f $i.FullName, \
                 [int64]($i.LastWriteTime.ToUniversalTime() - [datetime]'1970-01-01').TotalSeconds, $i.Length }}",
            powershell_quote(query),
        ))?
    } else {
        conn.run(&format!(
            "grep -ril --include='*.jsonl' {} {dir} 2>/dev/null | head -200 | while read -r f; do \
             m=$(stat -c '%Y' \"$f\" 2>/dev/null || stat -f '%m' \"$f\"); \
             s=$(stat -c '%s' \"$f\" 2>/dev/null || stat -f '%z' \"$f\"); \
             printf '%s\\t%s\\t%s\\n' \"$f\" \"$m\" \"$s\"; done",
            shell_quote(query)
        ))?
    };
    let mut hits = Vec::new();
    for line in out.lines() {
        let mut parts = line.splitn(3, '\t');
        let path = parts.next().unwrap_or("").trim().replace('\\', "/");
        if path.is_empty() {
            continue;
        }
        // 提取 id（文件名去 .jsonl）
        let id = path.rsplit('/').next()
            .unwrap_or("")
            .trim_end_matches(".jsonl")
            .to_string();
        let file_name = format!("{id}.jsonl");
        let mt_s = parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        let size = parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        hits.push(crate::types::SearchHit {
            project_key: project_key.unwrap_or("").to_string(),
            project_display: project_key.unwrap_or("").to_string(),
            session: crate::types::SessionMeta {
                id,
                file_name,
                path,
                title: String::new(),
                cwd: None,
                created: None,
                modified: mt_s * 1000,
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
/// 回收站目录：`~/.claude/.session-viewer-trash/`（POSIX）或 `$env:USERPROFILE\.claude\.session-viewer-trash`（Windows）。
pub fn remote_trash_exec(host_id: &str, method: &str, trash_file: &str, _extra: &str) -> Result<(), String> {
    let conns = connections().lock().map_err(|e| e.to_string())?;
    let conn = conns
        .get(host_id)
        .ok_or_else(|| format!("主机 {host_id} 未连接"))?;
    let win = is_win(conn);
    let trash_dir = if win {
        "$env:USERPROFILE\\.claude\\.session-viewer-trash"
    } else {
        "$HOME/.claude/.session-viewer-trash"
    };
    match method {
        "soft_delete" => {
            let p = if win { powershell_quote(trash_file) } else { posix_quote(trash_file) };
            if win {
                conn.run_ok(&format!("New-Item -ItemType Directory -Force -Path \"{trash_dir}\" | Out-Null; Move-Item -Force -LiteralPath {p} \"{trash_dir}/\" 2>$null"))?;
            } else {
                conn.run_ok(&format!("mkdir -p {trash_dir} && mv {p} {trash_dir}/"))?;
            }
        }
        "restore" => {
            let base = trash_file.trim_end_matches(".meta");
            let meta_path = if win {
                powershell_quote(&format!("{trash_dir}/{base}.meta"))
            } else {
                posix_quote(&format!("{trash_dir}/{base}.meta"))
            };
            let meta = if win {
                conn.run(&format!("Get-Content -Raw -LiteralPath {meta_path}"))?
            } else {
                conn.run(&format!("cat {meta_path} 2>/dev/null"))?
            };
            let meta: Value = serde_json::from_str(meta.trim()).map_err(|_| "远程 meta 缺失".to_string())?;
            let original = meta.get("originalPath").and_then(Value::as_str).ok_or("meta 缺 originalPath")?;
            let agent = meta.get("agent").and_then(Value::as_str).unwrap_or("claude");
            if remote_path_exists(conn, original)? {
                return Err(format!("目标已存在: {original}"));
            }
            let data = if agent == "file" || base.ends_with(".jsonl") {
                format!("{trash_dir}/{base}")
            } else {
                format!("{trash_dir}/{base}.jsonl")
            };
            let d = if win { powershell_quote(&data) } else { posix_quote(&data) };
            let o = if win { powershell_quote(original) } else { posix_quote(original) };
            let parent_raw = original.rsplit_once(['/', '\\']).map(|(p, _)| p).filter(|p| !p.is_empty()).unwrap_or(".");
            let parent = if win { powershell_quote(parent_raw) } else { posix_quote(parent_raw) };
            let meta_rm = if win { powershell_quote(&format!("{trash_dir}/{base}.meta")) } else { posix_quote(&format!("{trash_dir}/{base}.meta")) };
            if win {
                conn.run_ok(&format!(
                    "New-Item -ItemType Directory -Force -Path {parent} | Out-Null; \
                     Move-Item -Force -LiteralPath {d} {o}; \
                     Remove-Item -Force -LiteralPath {meta_rm}"
                ))?;
            } else {
                conn.run_ok(&format!("mkdir -p {parent} && mv {d} {o} && rm -f {meta_rm}"))?;
            }
        }
        "permanent_delete" => {
            let base = trash_file.trim_end_matches(".meta");
            let data_raw = if trash_file.contains('/') || trash_file.contains('\\') {
                trash_file.to_string()
            } else {
                format!("{trash_dir}/{base}")
            };
            let data_jsonl = format!("{trash_dir}/{base}.jsonl");
            let meta_raw = format!("{trash_dir}/{base}.meta");
            if win {
                conn.run_ok(&format!(
                    "Remove-Item -Recurse -Force -LiteralPath {}, {}, {} -ErrorAction SilentlyContinue",
                    powershell_quote(&data_raw),
                    powershell_quote(&data_jsonl),
                    powershell_quote(&meta_raw),
                ))?;
            } else {
                conn.run_ok(&format!(
                    "rm -rf {} {} {}",
                    posix_quote(&data_raw),
                    posix_quote(&data_jsonl),
                    posix_quote(&meta_raw),
                ))?;
            }
        }
        "empty" => {
            if win {
                conn.run_ok(&format!("Get-ChildItem -LiteralPath \"{trash_dir}\" -ErrorAction SilentlyContinue | Remove-Item -Recurse -Force"))?;
            } else {
                conn.run_ok(&format!("rm -rf {trash_dir}/*"))?;
            }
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
    let win = is_win(conn);
    let trash_dir = if win {
        "$env:USERPROFILE\\.claude\\.session-viewer-trash"
    } else {
        "$HOME/.claude/.session-viewer-trash"
    };
    // 一次往返列出回收站：.meta 行输出 `M\t<路径>\t<meta内容>`，.jsonl 行输出 `F\t<路径>\t<size>`。
    let out = if win {
        conn.run(&format!(
            "Get-ChildItem -LiteralPath \"{trash_dir}\" -File -ErrorAction SilentlyContinue | % {{ \
             if ($_.Name -like '*.meta') {{ \
               $c = Get-Content -Raw -LiteralPath $_.FullName -ErrorAction SilentlyContinue; \
               \"M`t{{0}}`t{{1}}\" -f $_.FullName, $c \
             }} else {{ \"F`t{{0}}`t{{1}}\" -f $_.FullName, $_.Length }} }}"
        ))?
    } else {
        conn.run(&format!(
            "for f in {trash_dir}/*.meta; do [ -f \"$f\" ] || continue; \
             printf 'M\\t%s\\t%s\\n' \"$f\" \"$(cat \"$f\" 2>/dev/null)\"; done; \
             for f in {trash_dir}/*.jsonl; do [ -f \"$f\" ] || continue; \
             s=$(stat -c %s \"$f\" 2>/dev/null || stat -f %z \"$f\"); \
             printf 'F\\t%s\\t%s\\n' \"$f\" \"$s\"; done"
        ))?
    };
    let mut items = Vec::new();
    for line in out.lines() {
        let mut parts = line.splitn(3, '\t');
        let kind = parts.next().unwrap_or("");
        let path = parts.next().unwrap_or("").trim().replace('\\', "/");
        let val = parts.next().unwrap_or("");
        if path.is_empty() { continue; }
        if kind == "M" && path.ends_with(".meta") {
            if let Ok(m) = serde_json::from_str::<Value>(val) {
                let agent = m.get("agent").and_then(Value::as_str).unwrap_or("claude").to_string();
                let original_path = m.get("originalPath").and_then(Value::as_str).unwrap_or("").to_string();
                let raw_project = m.get("projectLabel").and_then(Value::as_str).unwrap_or("");
                let project_label = if agent == "file" && raw_project.is_empty() {
                    original_path
                        .rsplit_once(['/', '\\'])
                        .map(|(p, _)| p.to_string())
                        .unwrap_or_default()
                } else {
                    raw_project.to_string()
                };
                let deleted_at = m.get("deletedAt").and_then(Value::as_u64).unwrap_or(0);
                let base = path.trim_end_matches(".meta");
                let data_file = if agent == "file" || base.ends_with(".jsonl") {
                    base.to_string()
                } else {
                    format!("{base}.jsonl")
                };
                let size = m.get("size").and_then(Value::as_u64).unwrap_or(0);
                let id = base.rsplit('/').next().unwrap_or("").to_string();
                let title = if agent == "file" {
                    original_path
                        .rsplit(['/', '\\'])
                        .next()
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| id.clone())
                } else {
                    m.get("title").and_then(Value::as_str).unwrap_or("").to_string()
                };
                items.push(crate::types::TrashItem {
                    trash_file: id,
                    agent,
                    project_label,
                    original_path,
                    trash_path: data_file,
                    deleted_at,
                    title,
                    size,
                });
            }
        } else if kind == "F" && path.ends_with(".jsonl") {
            // .jsonl 的 size 由对应的 .meta 行带出（上面的 meta 已用 size 字段承接），
            // 这里记录以便 .meta 缺失时至少能列出项。
            let id = path.rsplit('/').next().unwrap_or("").trim_end_matches(".jsonl").to_string();
            if items.iter().all(|i: &crate::types::TrashItem| i.trash_file != id) {
                let size = val.parse::<u64>().unwrap_or(0);
                items.push(crate::types::TrashItem {
                    trash_file: id,
                    agent: String::new(),
                    project_label: String::new(),
                    original_path: String::new(),
                    trash_path: path,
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
    let out = if is_win(conn) {
        conn.run(&format!("if (Test-Path -LiteralPath {} -PathType Container) {{ 'ok' }}", powershell_quote(path)))?
    } else {
        conn.run(&format!("test -d {} && echo ok", posix_quote(path)))?
    };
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
    let out = if is_win(&conn) {
        conn.run(&format!(
            "Get-ChildItem -LiteralPath {} -Force | % {{ if ($_.PSIsContainer) {{ $_.Name + '/' }} else {{ $_.Name }} }}",
            powershell_quote(path)
        ))?
    } else {
        conn.run(&format!("ls -1ap {} 2>/dev/null", posix_quote(path)))?
    };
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

/// 远程目录列举（带 size / mtime），供文件浏览器用。以 TAB 分隔输出后解析。
pub fn remote_list_dir_detailed(
    host_id: &str,
    path: &str,
    max_entries: usize,
) -> Result<Vec<FileTreeEntry>, String> {
    let conn = connected_client(host_id)?;
    let script = if is_win(&conn) {
        format!(
            "Get-ChildItem -LiteralPath {} -Force | % {{ \
             $t = if ($_.PSIsContainer) {{ 'dir' }} else {{ 'file' }}; \
             \"{{0}}`t{{1}}`t{{2}}`t{{3}}\" -f $_.Name, $t, $_.Length, [int64]($_.LastWriteTime.ToUniversalTime() - [datetime]'1970-01-01').TotalSeconds }}",
            powershell_quote(path)
        )
    } else {
        let pq = posix_quote(path);
        format!(
            "find {pq} -maxdepth 1 -mindepth 1 | while IFS= read -r f; do \
             b=${{f##*/}}; \
             if [ -d \"$f\" ]; then t=dir; else t=file; fi; \
             sz=$(stat -c %s \"$f\" 2>/dev/null || stat -f %z \"$f\"); \
             mt=$(stat -c %Y \"$f\" 2>/dev/null || stat -f %m \"$f\"); \
             printf '%s\\t%s\\t%s\\t%s\\n' \"$b\" \"$t\" \"$sz\" \"$mt\"; \
             done"
        )
    };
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

/// 远程文本文件读取，超 `max_bytes` 截断。POSIX 用 `head -c`；Windows 用 Get-Content 后本地截断。
/// 首 8KB 检出 NUL 判定为二进制（不可文本预览）。
pub fn remote_read_text_file(
    host_id: &str,
    path: &str,
    max_bytes: usize,
) -> Result<TextFileContent, String> {
    let conn = connected_client(host_id)?;
    let size = if is_win(&conn) {
        conn.run(&format!("(Get-Item -LiteralPath {}).Length", powershell_quote(path)))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0)
    } else {
        let pq = posix_quote(path);
        conn.run(&format!("stat -c %s {pq} 2>/dev/null || stat -f %z {pq}"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0)
    };
    let body = if is_win(&conn) {
        conn.run(&format!("Get-Content -Raw -Encoding UTF8 -LiteralPath {}", powershell_quote(path)))?
    } else {
        conn.run(&format!("head -c {max_bytes} {}", posix_quote(path)))?
    };
    let body = body.chars().take(max_bytes).collect::<String>();
    let binary = body.bytes().take(8192).any(|b| b == 0);
    Ok(TextFileContent {
        content: body,
        truncated: size > max_bytes as u64,
        binary,
    })
}

// ---- 远程文件管理（文件浏览器：新建 / 保存 / 软删） ----

fn remote_path_exists(conn: &ssh::SshClient, path: &str) -> Result<bool, String> {
    let out = if is_win(conn) {
        conn.run(&format!("if (Test-Path -LiteralPath {}) {{ 'EXISTS' }}", powershell_quote(path)))?
    } else {
        conn.run(&format!("test -e {} && echo EXISTS", posix_quote(path)))?
    };
    Ok(out.trim() == "EXISTS")
}

fn remote_parent_exists(conn: &ssh::SshClient, path: &str) -> Result<bool, String> {
    let normalized = path.replace('\\', "/");
    let parent = normalized.rsplit('/').nth(1).unwrap_or("");
    if parent.is_empty() {
        return Ok(false);
    }
    let out = if is_win(conn) {
        conn.run(&format!(
            "if (Test-Path -LiteralPath {} -PathType Container) {{ 'YES' }}",
            powershell_quote(parent)
        ))?
    } else {
        conn.run(&format!("test -d {} && echo YES", posix_quote(parent)))?
    };
    Ok(out.trim() == "YES")
}

/// 远程新建空文件 / 目录。父目录必须存在；目标已存在则报错（不覆盖）。
pub fn remote_file_create(host_id: &str, path: &str, is_dir: bool) -> Result<(), String> {
    let conn = connected_client(host_id)?;
    if remote_path_exists(&conn, path)? {
        return Err("目标已存在".to_string());
    }
    if !remote_parent_exists(&conn, path)? {
        return Err("父目录不存在".to_string());
    }
    if is_win(&conn) {
        let cmd = if is_dir {
            format!("New-Item -ItemType Directory -Path {} | Out-Null", powershell_quote(path))
        } else {
            format!("New-Item -ItemType File -Path {} | Out-Null", powershell_quote(path))
        };
        conn.run_ok(&cmd)?;
    } else {
        let cmd = if is_dir {
            format!("mkdir {}", posix_quote(path))
        } else {
            format!("touch {}", posix_quote(path))
        };
        conn.run_ok(&cmd)?;
    }
    Ok(())
}

/// 远程写文本文件（覆盖）。内容经 base64 传输，避免引号 / 换行 / shell 元字符问题。
/// 先写临时文件再原子 `mv`，失败不会留下半个残缺文件。
pub fn remote_write_text_file(host_id: &str, path: &str, content: &str) -> Result<(), String> {
    use base64::engine::general_purpose::STANDARD as B64;
    use base64::Engine;
    let conn = connected_client(host_id)?;
    if is_win(&conn) {
        let exists_dir = conn.run(&format!(
            "if (Test-Path -LiteralPath {} -PathType Container) {{ 'DIR' }}",
            powershell_quote(path)
        ))?;
        if exists_dir.trim() == "DIR" {
            return Err("目标是一个目录".to_string());
        }
        let b64 = B64.encode(content.as_bytes());
        conn.run_ok(&format!(
            "[System.IO.File]::WriteAllBytes({}, [System.Convert]::FromBase64String('{}'))",
            powershell_quote(path),
            b64
        ))?;
        return Ok(());
    }
    // POSIX（Linux / macOS）统一用 `sh -lc`，base64 解码兼容 GNU(-d) 与 BSD(-D)。
    let b64 = B64.encode(content.as_bytes());
    let tmp = format!("{path}.ccsv-tmp-{}", std::process::id());
    let cmd = format!(
        "printf %s '{}' | {{ base64 -d 2>/dev/null || base64 -D; }} > {} && mv {} {}",
        b64,
        posix_quote(&tmp),
        posix_quote(&tmp),
        posix_quote(path)
    );
    if let Err(e) = conn.run_ok(&cmd) {
        let _ = conn.run_ok(&format!("rm -f {}", posix_quote(&tmp)));
        return Err(e);
    }
    Ok(())
}

/// 远程软删：把任意文件 / 目录 `mv` 进远端共享回收站 `~/.claude/.session-viewer-trash/`
/// （Windows：`$env:USERPROFILE\.claude\.session-viewer-trash`）。时间戳前缀避免同名
/// 不同源的文件互相覆盖。App 回收站列表只扫 `*.jsonl` / `*.meta`，普通文件不会混入。
pub fn remote_file_soft_delete(host_id: &str, path: &str) -> Result<(), String> {
    use base64::Engine;
    use crate::util::now_millis;
    let conn = connected_client(host_id)?;
    if !remote_path_exists(&conn, path)? {
        return Err("文件不存在".to_string());
    }
    let win = is_win(&conn);
    let trash_dir = if win {
        "$env:USERPROFILE\\.claude\\.session-viewer-trash"
    } else {
        "$HOME/.claude/.session-viewer-trash"
    };
    let norm = path.replace('\\', "/");
    let base = norm.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or("item");
    let parent_label = norm.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
    let ts = now_millis();
    let meta_json = serde_json::json!({
        "agent": "file",
        "originalPath": path,
        "originalRootPath": path,
        "entryRelativePath": "",
        "storageKind": "file",
        "projectLabel": parent_label,
        "deletedAt": ts,
    })
    .to_string();
    let b64 = base64::engine::general_purpose::STANDARD.encode(meta_json.as_bytes());
    if win {
        // PowerShell 命令参数位置不支持隐式拼接，用括号包住表达式强制 expression mode：
        //   ("$env:USERPROFILE\.claude\.session-viewer-trash/1234567890-" + 'base')
        let target = format!(
            "(\"{trash_dir}/{ts}-\" + {})",
            powershell_quote(base)
        );
        let meta_target = format!(
            "(\"{trash_dir}/{ts}-\" + {})",
            powershell_quote(&format!("{base}.meta"))
        );
        conn.run_ok(&format!(
            "New-Item -ItemType Directory -Force -Path \"{trash_dir}\" | Out-Null; \
             Move-Item -Force -LiteralPath {} {target} 2>$null; \
             [IO.File]::WriteAllBytes({meta_target}, [Convert]::FromBase64String('{b64}'))",
            powershell_quote(path),
        ))?;
    } else {
        // POSIX shell 隐式拼接：双引号段展开 `$HOME`，单引号段保护基名：
        //   "$HOME/.claude/.session-viewer-trash/"1234567890-'base'
        let target = format!(
            "\"{trash_dir}/\"{ts}-{}",
            posix_quote(base)
        );
        let meta_target = format!(
            "\"{trash_dir}/\"{ts}-{}",
            posix_quote(&format!("{base}.meta"))
        );
        conn.run_ok(&format!(
            "mkdir -p \"{trash_dir}\" && mv {} {target} && printf '%s' '{b64}' | (base64 -d 2>/dev/null || base64 -D) > {meta_target}",
            posix_quote(path),
        ))?;
    }
    Ok(())
}

/// 远程重命名（同目录改名）：源必须存在、目标不能已存在（不覆盖）。POSIX 走 `mv`，
/// Windows 走 `Move-Item`，引号统一走既有 quote helper。
pub fn remote_file_rename(host_id: &str, path: &str, new_path: &str) -> Result<(), String> {
    let conn = connected_client(host_id)?;
    if !remote_path_exists(&conn, path)? {
        return Err("文件不存在".to_string());
    }
    if remote_path_exists(&conn, new_path)? {
        return Err("目标已存在".to_string());
    }
    if is_win(&conn) {
        conn.run_ok(&format!(
            "Move-Item -LiteralPath {} -Destination {}",
            powershell_quote(path),
            powershell_quote(new_path)
        ))?;
    } else {
        conn.run_ok(&format!(
            "mv {} {}",
            posix_quote(path),
            posix_quote(new_path)
        ))?;
    }
    Ok(())
}

/// 远程目录下的 JSONL 会话统计（count, last_mtime_ms）。书签目录用。
pub fn remote_dir_stats(host_id: &str, path: &str) -> Result<(usize, u64), String> {
    let conn = connected_client(host_id)?;
    let out = if is_win(&conn) {
        conn.run(&format!(
            "$f = Get-ChildItem -LiteralPath {} -Recurse -File -Filter '*.jsonl' -ErrorAction SilentlyContinue; \
             $cnt = @($f).Count; $last = 0; \
             foreach ($i in $f) {{ $t = [int64]($i.LastWriteTime.ToUniversalTime() - [datetime]'1970-01-01').TotalSeconds; if ($t -gt $last) {{ $last = $t }} }}; \
             \"$cnt`t$last\"",
            powershell_quote(path)
        ))?
    } else {
        conn.run(&format!(
            "n=0; last=0; \
             while IFS= read -r f; do \
               n=$((n+1)); \
               m=$(stat -c '%Y' \"$f\" 2>/dev/null || stat -f '%m' \"$f\"); \
               [ \"$m\" -gt \"$last\" ] && last=$m; \
             done < <(find {} -maxdepth 4 -name '*.jsonl' 2>/dev/null); \
             printf '%s\\t%s\\n' \"$n\" \"$last\"",
            posix_quote(path)
        ))?
    };
    let parts: Vec<&str> = out.trim().split('\t').collect();
    let count = parts.first().and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
    let last = parts.get(1).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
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
    // 单条脚本：列出 jsonl + mtime + size，一次往返。
    let out = if is_win(&conn) {
        conn.run(&format!(
            "Get-ChildItem -LiteralPath {} -Recurse -File -Filter '*.jsonl' -ErrorAction SilentlyContinue | % {{ \
             \"{{0}}`t{{1}}`t{{2}}\" -f $_.FullName, [int64]($_.LastWriteTime.ToUniversalTime() - [datetime]'1970-01-01').TotalSeconds, $_.Length }}",
            powershell_quote(path)
        ))?
    } else {
        conn.run(&format!(
            "find {} -maxdepth 4 -name '*.jsonl' 2>/dev/null | while read -r f; do \
             m=$(stat -c '%Y' \"$f\" 2>/dev/null || stat -f '%m' \"$f\"); \
             s=$(stat -c '%s' \"$f\" 2>/dev/null || stat -f '%z' \"$f\"); \
             printf '%s\\t%s\\t%s\\n' \"$f\" \"$m\" \"$s\"; done",
            posix_quote(path)
        ))?
    };
    let mut files: Vec<(String, u64, u64)> = Vec::new(); // (path, mtime_ms, size)
    for line in out.lines() {
        let mut parts = line.splitn(3, '\t');
        let f = parts.next().unwrap_or("").trim().replace('\\', "/");
        if f.is_empty() {
            continue;
        }
        let mt_s = parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        let size = parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        files.push((f, mt_s * 1000, size));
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

/// PowerShell 单引号转义（`'` → `''`）。
pub fn powershell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// 把 AgentCommand 序列化为 PowerShell 调用字符串（`& '<program>' '<arg1>' ...`）。
pub fn ps_agent_command(cmd: &crate::agent_command::AgentCommand) -> String {
    let mut parts = Vec::with_capacity(1 + cmd.args().len() + usize::from(cmd.has_extra_args()));
    parts.push(format!("& {}", powershell_quote(cmd.program())));
    parts.extend(cmd.args().iter().map(|a| powershell_quote(a)));
    if cmd.has_extra_args() {
        parts.push(cmd.extra_args().to_string());
    }
    parts.join(" ")
}

/// 把 PS 脚本包成远程命令 argv（`powershell -NoProfile -EncodedCommand <b64>`），
/// 作为 ssh 的单个参数传入。用于 spawn / chat 等需要在 Windows 目标跑脚本的场景。
pub fn powershell_remote_argv(script: &str) -> String {
    use base64::engine::general_purpose::STANDARD as B64;
    use base64::Engine;
    let utf16le: Vec<u8> = script
        .encode_utf16()
        .flat_map(|c| c.to_le_bytes())
        .collect();
    format!("powershell -NoProfile -EncodedCommand {}", B64.encode(utf16le))
}

/// 已连接主机的 shell 方言。
pub fn host_dialect(host_id: &str) -> Result<ssh::Dialect, String> {
    connections()
        .lock()
        .map_err(|e| e.to_string())?
        .get(host_id)
        .map(|c| c.dialect())
        .ok_or_else(|| format!("主机 {host_id} 未连接"))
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

/// 构造远程批量查询文件 mtime（秒）的 shell 脚本，每条输出 `<idx>\t<mtime_sec>`。
pub fn build_remote_batch_mtime_script(win: bool, file_items: &[(usize, &str)]) -> String {
    let mut parts = Vec::with_capacity(file_items.len());
    for &(idx, path) in file_items {
        if win {
            let qp = powershell_quote(path);
            parts.push(format!(
                "if (Test-Path -LiteralPath {qp}) {{ $i=Get-Item -LiteralPath {qp}; \"{{0}}`t{{1}}\" -f {idx}, [int64]($i.LastWriteTime.ToUniversalTime() - [datetime]'1970-01-01').TotalSeconds }} else {{ \"{idx}`t0\" }}"
            ));
        } else {
            let qp = posix_quote(path);
            parts.push(format!(
                "mt=$(stat -c '%Y' {qp} 2>/dev/null || stat -f '%m' {qp} 2>/dev/null || echo 0); printf '%d\\t%s\\n' {idx} \"$mt\""
            ));
        }
    }
    parts.join(if win { "; " } else { "; " })
}

/// 解析 `build_remote_batch_mtime_script` 的输出（秒 → 毫秒）。
pub fn parse_remote_batch_mtime_output(out: &str) -> HashMap<usize, u64> {
    let mut result = HashMap::new();
    for line in out.lines() {
        let Some((idx_s, mt_s)) = line.trim().split_once('\t') else {
            continue;
        };
        if let (Ok(idx), Ok(sec)) = (idx_s.trim().parse::<usize>(), mt_s.trim().parse::<u64>()) {
            result.insert(idx, sec.saturating_mul(1000));
        }
    }
    result
}

/// 单台远程主机批量查询关注会话的最近活跃时间（毫秒）：
/// - 文件型会话合并为 1 条 `stat` 脚本
/// - `opencode` 会话合并为 1 条 `SELECT id, time_updated FROM session WHERE id IN (...)`
pub fn remote_batch_session_mtime(
    host_id: &str,
    items: &[(usize, &str, &str)],
) -> HashMap<usize, u64> {
    let mut out = HashMap::new();
    if items.is_empty() {
        return out;
    }
    let Ok(conn) = connected_client(host_id) else {
        return out;
    };
    let win = is_win(&conn);
    let mut file_items: Vec<(usize, &str)> = Vec::new();
    let mut opencode_items: Vec<(usize, String)> = Vec::new();
    for &(idx, agent, path) in items {
        if agent == "opencode" {
            if let Ok(sid) = crate::agents::opencode::session_id_of(path) {
                opencode_items.push((idx, sid.to_string()));
            }
        } else {
            file_items.push((idx, path));
        }
    }
    if !file_items.is_empty() {
        let script = build_remote_batch_mtime_script(win, &file_items);
        if let Ok(raw) = conn.run(&script) {
            out.extend(parse_remote_batch_mtime_output(&raw));
        }
    }
    if !opencode_items.is_empty() {
        let in_list: Vec<String> = opencode_items.iter().map(|(_, sid)| sql_str(sid)).collect();
        let sql = format!(
            "SELECT id, time_updated FROM session WHERE id IN ({});",
            in_list.join(", ")
        );
        let db_expr = if win {
            "$env:USERPROFILE\\.local\\share\\opencode\\opencode.db"
        } else {
            "${XDG_DATA_HOME:-$HOME/.local/share}/opencode/opencode.db"
        };
        if let Ok(rows) = conn.sqlite(db_expr, &sql) {
            let mut by_id: HashMap<String, u64> = HashMap::new();
            for row in rows {
                if let Some(id) = row_str(&row, "id") {
                    let ts = row_i64(&row, "time_updated").max(0) as u64;
                    by_id.insert(id.to_string(), ts);
                }
            }
            for (idx, sid) in opencode_items {
                if let Some(&ts) = by_id.get(&sid) {
                    out.insert(idx, ts);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod batch_mtime_tests {
    use super::*;

    #[test]
    fn batch_mtime_script_and_parser_roundtrip() {
        let posix = build_remote_batch_mtime_script(false, &[(0, "/tmp/a.jsonl"), (2, "/tmp/b'c.jsonl")]);
        assert!(posix.contains("'/tmp/a.jsonl'"));
        assert!(posix.contains("'/tmp/b'\\''c.jsonl'"));

        let win = build_remote_batch_mtime_script(true, &[(1, "C:\\a\\b'c.jsonl")]);
        assert!(win.contains("'C:\\a\\b''c.jsonl'"));

        let parsed = parse_remote_batch_mtime_output("0\t1700000001\n2\t0\ninvalid\n");
        assert_eq!(parsed.get(&0), Some(&1_700_000_001_000));
        assert_eq!(parsed.get(&2), Some(&0));
    }
}