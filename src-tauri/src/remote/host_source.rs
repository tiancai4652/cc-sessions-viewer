// SSH shell 命令实现的 SessionSource。
//
// 远程 = 同一数据源在远端，**复用本地 agent 解析代码**：
//   - 文件型 agent（claude/codex/grok/kimi/pi/agy）：`cat` 远程文件到本地临时文件 → 本地 agent 解析。
//   - opencode（SQLite 库）：远程 `sqlite3 -json` 执行与本地相同的 SQL → 结果传回本地解析。
// 交互（resume/chat/PTY）由"命令在远程执行"天然保证，实时性由"读/查在远程"保证。
//
// 平台适配：stat/find 命令在远程 shell 自适配（GNU `stat -c` 与 BSD `stat -f` 都试）。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;

use crate::agent_command::AgentCommand;
use crate::agents::{ChatEvent, ChatProcessModel, SessionSource, SessionStorageKind, SessionStorageUnit};
use crate::remote::ssh::SshClient;
use crate::stats::types::Turn;
use crate::types::{
    Msg, PiTreeNode, ProjectInfo, SessionMeta, SessionPage, SlashCommand, UsageSummary,
};

/// 远程会话源：每个方法 = 一条 ssh 命令 + 可选本地解析。
pub struct HostSource {
    client: Arc<SshClient>,
    agent: String,
}

/// 每 agent 的根目录 shell 展开式。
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

/// opencode 远程库路径（xdg-basedir，与本地 data_dir 一致）。
fn opencode_db_expr() -> &'static str {
    "${XDG_DATA_HOME:-$HOME/.local/share}/opencode/opencode.db"
}

impl HostSource {
    pub fn new(client: Arc<SshClient>, agent: String) -> Self {
        Self { client, agent }
    }

    fn ssh(&self, cmd: &str) -> Result<String, String> {
        self.client.run(cmd)
    }

    /// 把 `$HOME/...` 之类的 shell 变量路径展开成远程绝对路径。
    /// SessionMeta.path 会被 `cat <path>` 单引号引用，里面留变量不会展开，必须先解析成绝对路径。
    fn resolve_root(&self, expr: &str) -> Result<String, String> {
        let out = self.ssh(&format!("echo {expr}"))?;
        let abs = out.trim().to_string();
        if abs.is_empty() {
            return Err(format!("无法解析远程路径: {expr}"));
        }
        Ok(abs)
    }

    fn sqlite(&self, sql: &str) -> Result<Vec<Value>, String> {
        self.client.sqlite(opencode_db_expr(), sql)
    }

    /// cat 远程文件到本地临时文件，返回路径。用完应清理。
    fn cat_to_temp(&self, path: &str) -> Result<PathBuf, String> {
        let mut tmp = std::env::temp_dir();
        tmp.push(format!("cc-sv-remote-{}-{}", std::process::id(), uuid::Uuid::new_v4()));
        let content = self.ssh(&format!("cat {}", shell_quote(path)))?;
        std::fs::write(&tmp, &content).map_err(|e| format!("写临时文件失败: {e}"))?;
        Ok(tmp)
    }

    /// 用一个临时文件执行本地 agent 解析，再清理。
    fn with_temp<T>(&self, path: &str, f: impl FnOnce(&str, &Path) -> Result<T, String>) -> Result<T, String> {
        let tmp = self.cat_to_temp(path)?;
        let result = f(path, &tmp);
        let _ = std::fs::remove_file(&tmp);
        result
    }

    fn local_source(&self) -> Result<Box<dyn SessionSource>, String> {
        crate::agents::source(&self.agent)
    }

    fn is_opencode(&self) -> bool {
        self.agent == "opencode"
    }

    // ─── opencode 远程实现（复用 opencode.rs 的 SQL + 解析）───

    fn opencode_list_projects(&self, include_archived: bool) -> Result<Vec<ProjectInfo>, String> {
        let sql = crate::agents::opencode::LIST_PROJECTS_SQL.replace("(1 OR", &format!("({} OR", include_archived));
        let rows = self.sqlite(&sql)?;
        let mut out = Vec::new();
        for row in rows {
            let id = row_str(&row, "id").unwrap_or("").to_string();
            let worktree = row_str(&row, "worktree").unwrap_or("").to_string();
            let count = row_i64(&row, "COUNT(s.id)").max(0) as usize;
            let last = row_i64(&row, "COALESCE(MAX(s.time_updated), p.time_updated)");
            if count == 0 {
                continue;
            }
            out.push(ProjectInfo {
                dir_name: id,
                display_path: worktree,
                session_count: count,
                last_modified: last.max(0) as u64,
                exists: true,
                bookmarked: false,
                parent_dir_name: None,
                worktree_name: None,
            });
        }
        out.sort_by_key(|p| std::cmp::Reverse(p.last_modified));
        Ok(out)
    }

    fn opencode_list_sessions(
        &self,
        project_key: &str,
        offset: usize,
        limit: usize,
        include_archived: bool,
    ) -> Result<SessionPage, String> {
        let cols = crate::agents::opencode::SESSION_COLS;
        let arch = if include_archived { "1" } else { "0" };
        let count_sql = format!(
            "SELECT COUNT(*) FROM session s WHERE s.project_id = {pk} AND s.parent_id IS NULL AND ({arch} OR s.time_archived IS NULL)",
            pk = sql_str(project_key),
        );
        let total: i64 = self
            .sqlite(&count_sql)?
            .first()
            .and_then(|r| r.get("COUNT(*)").and_then(Value::as_i64))
            .unwrap_or(0);
        let list_sql = format!(
            "SELECT {cols} FROM session s \
             WHERE s.project_id = {pk} AND s.parent_id IS NULL AND ({arch} OR s.time_archived IS NULL) \
             ORDER BY s.time_updated DESC LIMIT {limit} OFFSET {offset}",
            pk = sql_str(project_key),
        );
        let rows = self.sqlite(&list_sql)?;
        let mut sessions = Vec::new();
        for row in rows {
            let meta = crate::agents::opencode::session_meta_from_cols(
                row_str(&row, "id").unwrap_or("").to_string(),
                row_str(&row, "slug").unwrap_or("").to_string(),
                row_str(&row, "title").unwrap_or("").to_string(),
                row_str(&row, "directory").unwrap_or("").to_string(),
                row_i64(&row, "time_created"),
                row_i64(&row, "time_updated"),
                row.get("time_archived").and_then(Value::as_i64),
                row_i64(&row, "message_count"),
                row_i64(&row, "size"),
            );
            sessions.push(meta);
        }
        Ok(SessionPage { total: total.max(0) as usize, sessions })
    }

    fn codex_list_sessions(
        &self,
        cwd: &str,
        offset: usize,
        limit: usize,
        _include_internal: bool,
        _include_archived: bool,
    ) -> Result<SessionPage, String> {
        // 遍历 ~/.codex/sessions 下所有 rollout，首行 session_meta 里 payload.cwd == project
        // root 必须解析成绝对路径：SessionMeta.path 会被 cat 时单引号包住，留着 $HOME 不展开会找不到文件。
        let root = self.resolve_root(agent_root("codex"))?;
        let files = self.ssh(&format!("find {root} -name 'rollout-*.jsonl' 2>/dev/null"))?;
        let mut matched: Vec<(String, u64, u64, String)> = Vec::new(); // (id, mtime_ms, size, path)
        for f in files.lines() {
            let f = f.trim();
            if f.is_empty() {
                continue;
            }
            // 首行提取 cwd + id
            let fq = shell_quote(f);
            let head = self.ssh(&format!("head -1 {fq} 2>/dev/null")).unwrap_or_default();
            let Ok(v) = serde_json::from_str::<Value>(&head) else {
                continue;
            };
            let payload = v.get("payload").unwrap_or(&Value::Null);
            let file_cwd = payload.get("cwd").and_then(Value::as_str).unwrap_or("");
            if file_cwd != cwd {
                continue;
            }
            let id = payload
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if id.is_empty() {
                continue;
            }
            let stat = self
                .ssh(&format!("stat -c '%Y\\t%s' {fq} 2>/dev/null || stat -f '%m\\t%z' {fq} 2>/dev/null"))
                .unwrap_or_default();
            let sp: Vec<&str> = stat.trim().split('\t').collect();
            let mtime = sp.first().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0) * 1000;
            let size = sp.get(1).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            matched.push((id, mtime, size, f.to_string()));
        }
        matched.sort_by_key(|m| std::cmp::Reverse(m.1));
        let total = matched.len();
        let page = matched
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|(id, mtime, size, path)| {
                let file_name = format!("{id}.jsonl");
                SessionMeta {
                    id: id.clone(),
                    file_name,
                    path,
                    title: String::new(),
                    cwd: Some(cwd.to_string()),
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
                }
            })
            .collect();
        Ok(SessionPage { total, sessions: page })
    }

    fn opencode_read_session(&self, path: &str) -> Result<Vec<Msg>, String> {
        let sid = crate::agents::opencode::session_id_of(path)?.to_string();
        let sid_sql = sql_str(&sid);
        let messages = self.sqlite(&format!(
            "{} WHERE session_id = {sid_sql} ORDER BY time_created, id",
            crate::agents::opencode::READ_MESSAGES_SQL_BASE
        ))?;
        let parts_rows = self.sqlite(&format!(
            "{} WHERE session_id = {sid_sql} ORDER BY time_created, id",
            crate::agents::opencode::READ_PARTS_SQL_BASE
        ))?;
        // 组装成 read_from_data 需要的结构
        let mut parts: std::collections::HashMap<String, Vec<Value>> = Default::default();
        for row in parts_rows {
            let mid = row_str(&row, "message_id").unwrap_or("").to_string();
            let data = row_str(&row, "data").unwrap_or("");
            if let Ok(v) = serde_json::from_str::<Value>(data) {
                parts.entry(mid).or_default().push(v);
            }
        }
        let mut msgs: Vec<(String, Value, i64)> = Vec::new();
        for row in messages {
            let mid = row_str(&row, "id").unwrap_or("").to_string();
            let data = row_str(&row, "data").unwrap_or("");
            let t = row_i64(&row, "time_created");
            let env = serde_json::from_str::<Value>(data).unwrap_or(Value::Null);
            msgs.push((mid, env, t));
        }
        crate::agents::opencode::read_from_data(msgs, parts)
    }

    /// Codex 项目 = 按首行 `payload.cwd` 分组的 rollout 集合（与本地实现一致）。
    fn codex_list_projects(
        &self,
        _include_internal: bool,
        _include_archived: bool,
    ) -> Result<Vec<ProjectInfo>, String> {
        let root = agent_root("codex");
        let files = self.ssh(&format!("find {root} -name 'rollout-*.jsonl' 2>/dev/null"))?;
        let mut map: std::collections::HashMap<String, (usize, u64)> = Default::default();
        for f in files.lines() {
            let f = f.trim();
            if f.is_empty() {
                continue;
            }
            let fq = shell_quote(f);
            let head = self.ssh(&format!("head -1 {fq} 2>/dev/null")).unwrap_or_default();
            let Ok(v) = serde_json::from_str::<Value>(&head) else {
                continue;
            };
            let cwd = v
                .pointer("/payload/cwd")
                .and_then(Value::as_str)
                .unwrap_or("(未知目录)")
                .to_string();
            let mtime = self
                .ssh(&format!("sh -c 'stat -c \"%Y\" \"$1\" 2>/dev/null || stat -f \"%m\" \"$1\" 2>/dev/null' _ {fq}"))
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok())
                .unwrap_or(0)
                * 1000;
            let entry = map.entry(cwd).or_insert((0, 0));
            entry.0 += 1;
            if mtime > entry.1 {
                entry.1 = mtime;
            }
        }
        let mut out: Vec<ProjectInfo> = map
            .into_iter()
            .map(|(cwd, (count, last))| ProjectInfo {
                dir_name: cwd.clone(),
                display_path: cwd,
                session_count: count,
                last_modified: last,
                exists: true,
                bookmarked: false,
                parent_dir_name: None,
                worktree_name: None,
            })
            .collect();
        out.sort_by_key(|p| std::cmp::Reverse(p.last_modified));
        Ok(out)
    }
}

/// POSIX shell 单引号转义。
fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// sqlite3 -json 行对象 → 值（按 key 取）。
fn row_str<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str)
}
fn row_i64(row: &Value, key: &str) -> i64 {
    row.get(key)
        .and_then(Value::as_i64)
        .unwrap_or_else(|| row.get(key).and_then(Value::as_u64).unwrap_or(0) as i64)
}

// ─── SessionSource 实现 ─────────────────────────────────────────

impl SessionSource for HostSource {
    fn name(&self) -> &'static str {
        "remote"
    }

    // ─── 列项目 ────────────────────────────────────────────────

    fn list_projects(
        &self,
        include_codex_internal: bool,
        include_codex_archived: bool,
    ) -> Result<Vec<ProjectInfo>, String> {
        if self.is_opencode() {
            return self.opencode_list_projects(include_codex_archived);
        }
        if self.agent == "codex" {
            return self.codex_list_projects(include_codex_internal, include_codex_archived);
        }
        let root = agent_root(&self.agent);
        if root.is_empty() {
            return Err("此 agent 暂不支持远程浏览".into());
        }
        let out = self.ssh(&format!("ls -d \"{root}\"/*/ 2>/dev/null"))?;
        let mut projects = Vec::new();
        for line in out.lines() {
            let dir = line.trim_end_matches('/');
            let dir_name = match dir.rsplit('/').next() {
                Some(n) => n.to_string(),
                None => continue,
            };
            let files_cmd = format!("find {root}/{dir_name} -name '*.jsonl' 2>/dev/null");
            let files = self.ssh(&files_cmd)?;
            let mut count = 0usize;
            let mut last_ms = 0u64;
            for f in files.lines() {
                let f = f.trim();
                if f.is_empty() {
                    continue;
                }
                count += 1;
                let fq = shell_quote(f);
                let mtime = self
                    .ssh(&format!("sh -c 'stat -c \"%Y\" \"$1\" 2>/dev/null || stat -f \"%m\" \"$1\" 2>/dev/null' _ {fq}"))
                    .ok()
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .unwrap_or(0)
                    * 1000;
                if mtime > last_ms {
                    last_ms = mtime;
                }
            }
            if count == 0 {
                continue;
            }
            // display_path：Claude 的 dir_name 是 encode 过的，用 fallback 替换
            let display_path = if self.agent == "claude" {
                dir_name.replace('-', "/")
            } else {
                dir_name.clone()
            };
            projects.push(ProjectInfo {
                dir_name,
                display_path,
                session_count: count,
                last_modified: last_ms,
                exists: true,
                bookmarked: false,
                parent_dir_name: None,
                worktree_name: None,
            });
        }
        projects.sort_by_key(|p| std::cmp::Reverse(p.last_modified));
        let _ = (include_codex_internal, include_codex_archived);
        Ok(projects)
    }

    // ─── 列会话 ────────────────────────────────────────────────

    fn list_sessions(
        &self,
        project_key: &str,
        offset: usize,
        limit: usize,
        include_codex_internal: bool,
        include_codex_archived: bool,
    ) -> Result<SessionPage, String> {
        if self.is_opencode() {
            return self.opencode_list_sessions(project_key, offset, limit, include_codex_archived);
        }
        if self.agent == "codex" {
            return self.codex_list_sessions(project_key, offset, limit, include_codex_internal, include_codex_archived);
        }
        let root = agent_root(&self.agent);
        let dir = format!("{root}/{project_key}");
        let cmd = format!(
            "find {dir} -name '*.jsonl' 2>/dev/null | while read -r f; do \
             m=$(stat -c '%Y' \"$f\" 2>/dev/null || stat -f '%m' \"$f\" 2>/dev/null); \
             s=$(stat -c '%s' \"$f\" 2>/dev/null || stat -f '%z' \"$f\" 2>/dev/null); \
             echo \"$m\\t$s\\t$(basename \"$f\" .jsonl)\"; done"
        );
        let out = self.ssh(&cmd)?;
        let mut sessions = Vec::new();
        for line in out.lines() {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() < 3 {
                continue;
            }
            let mtime_s = parts[0].parse::<u64>().unwrap_or(0);
            let size = parts[1].parse::<u64>().unwrap_or(0);
            let id = parts[2].to_string();
            let file_name = format!("{id}.jsonl");
            let path = format!("{dir}/{file_name}");
            sessions.push(SessionMeta {
                id,
                file_name,
                path,
                title: String::new(),
                cwd: None,
                created: None,
                modified: mtime_s * 1000,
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
            });
        }
        sessions.sort_by_key(|s| std::cmp::Reverse(s.modified));
        let total = sessions.len();
        let page: Vec<SessionMeta> = sessions.into_iter().skip(offset).take(limit).collect();
        let page = page.into_iter().map(|mut s| {
            let sp = shell_quote(&s.path);
            if let Ok(title) = self.ssh(&format!("head -c 8192 {sp} 2>/dev/null | grep -o '\"custom-title\":\"[^\"]*\"' | tail -1 | head -c 200")) {
                if !title.trim().is_empty() {
                    let t = title.trim().trim_start_matches("\"custom-title\":\"").trim_end_matches('"');
                    s.title = t.to_string();
                }
            }
            if s.title.is_empty() {
                let sp = shell_quote(&s.path);
                if let Ok(first) = self.ssh(&format!("head -c 4096 {sp} 2>/dev/null | grep -o '\"text\":\"[^\"]*\"' | head -1 | head -c 100")) {
                    let t = first.trim().trim_start_matches("\"text\":\"").trim_end_matches('"').to_string();
                    s.title = crate::util::clean_title(&t);
                }
            }
            s
        }).collect();
        Ok(SessionPage { total, sessions: page })
    }

    // ─── 读会话 ────────────────────────────────────────────────

    fn read_session(&self, path: &str) -> Result<Vec<Msg>, String> {
        self.read_session_at(path, None)
    }

    fn read_session_at(&self, path: &str, _leaf_id: Option<&str>) -> Result<Vec<Msg>, String> {
        if self.is_opencode() {
            return self.opencode_read_session(path);
        }
        self.with_temp(path, |path, tmp| {
            let src = crate::agents::source(&self.agent)?;
            src.read_session(tmp.to_str().unwrap_or(path))
        })
    }

    // ─── 会话树 / 导出 ─────────────────────────────────────────

    fn session_tree(&self, _path: &str) -> Result<Vec<PiTreeNode>, String> {
        Err("远程主机不支持会话树".into())
    }

    fn session_export_json(&self, _path: &str, _leaf_id: Option<&str>) -> Result<String, String> {
        Err("远程主机不支持原始会话导出".into())
    }

    fn usage_summary(&self, path: &str) -> Result<UsageSummary, String> {
        if self.is_opencode() {
            let sid = crate::agents::opencode::session_id_of(path)?;
            let rows = self.sqlite(&format!("{} WHERE id = {}", crate::agents::opencode::USAGE_SQL_BASE, sql_str(sid)))?;
            let Some(row) = rows.first() else {
                return Ok(UsageSummary::default());
            };
            return Ok(UsageSummary {
                input_tokens: row_i64(row, "tokens_input").max(0) as u64,
                output_tokens: row_i64(row, "tokens_output").max(0) as u64,
                reasoning_output_tokens: row_i64(row, "tokens_reasoning").max(0) as u64,
                cache_read_input_tokens: row_i64(row, "tokens_cache_read").max(0) as u64,
                cache_creation_input_tokens: row_i64(row, "tokens_cache_write").max(0) as u64,
                cache_creation_1h_input_tokens: 0,
                total: 0,
            }
            .finalize());
        }
        self.with_temp(path, |_path, tmp| {
            crate::agents::session_usage(&*self.local_source()?, tmp.to_str().ok_or("bad path")?)
        })
    }

    fn context_usage(&self, path: &str) -> Result<UsageSummary, String> {
        if self.is_opencode() {
            let sid = crate::agents::opencode::session_id_of(path)?;
            let rows = self.sqlite(&format!(
                "{} WHERE session_id = {} ORDER BY time_created DESC, id DESC LIMIT 50",
                crate::agents::opencode::CONTEXT_USAGE_SQL_BASE,
                sql_str(sid),
            ))?;
            for row in rows {
                let Ok(env) = serde_json::from_str::<Value>(row_str(&row, "data").unwrap_or("")) else {
                    continue;
                };
                if env.get("role").and_then(Value::as_str) != Some("assistant") {
                    continue;
                }
                if let Some(t) = env.get("tokens") {
                    let u = crate::agents::opencode::usage_from_tokens(t);
                    if u.total > 0 {
                        return Ok(u);
                    }
                }
            }
            return Ok(UsageSummary::default());
        }
        self.with_temp(path, |_path, tmp| {
            self.local_source()?.context_usage(tmp.to_str().ok_or("bad path")?)
        })
    }

    fn last_prompt(&self, path: &str) -> Result<Option<String>, String> {
        if self.is_opencode() {
            let sid = crate::agents::opencode::session_id_of(path)?;
            let rows = self.sqlite(&format!(
                "{} WHERE m.session_id = {sid} AND json_extract(m.data, '$.role') = 'user' \
                 AND json_extract(p.data, '$.type') = 'text' ORDER BY m.time_created DESC LIMIT 10",
                crate::agents::opencode::LAST_USER_TEXT_SQL_BASE,
                sid = sql_str(sid),
            ))?;
            for row in rows {
                let raw = row_str(&row, "data").unwrap_or("");
                let Ok(v) = serde_json::from_str::<Value>(raw) else {
                    continue;
                };
                let text = v.get("text").and_then(Value::as_str).unwrap_or("");
                if crate::agents::opencode::is_system_text(text)
                    || crate::agents::opencode::is_injected_context_text(text)
                {
                    continue;
                }
                let t = crate::util::truncate_subtitle(text);
                return Ok(if t.is_empty() { None } else { Some(t) });
            }
            return Ok(None);
        }
        self.with_temp(path, |_path, tmp| {
            self.local_source()?.last_prompt(tmp.to_str().ok_or("bad path")?)
        })
    }

    fn read_turns(&self, _path: &str) -> Result<Vec<Turn>, String> {
        Err("远程主机暂不支持统计".to_string())
    }

    // ─── 重命名 ────────────────────────────────────────────────

    fn rename_session(&self, path: &Path, name: &str) -> Result<(), String> {
        if self.is_opencode() {
            let sid = crate::agents::opencode::session_id_of(path.to_str().unwrap_or(""))?;
            let now = crate::util::now_millis();
            self.client.sqlite_exec(
                opencode_db_expr(),
                &format!(
                    "UPDATE session SET title = {name}, time_updated = {now} WHERE id = {sid}",
                    name = sql_str(name),
                    sid = sql_str(sid),
                ),
            )?;
            return Ok(());
        }
        // 文件型：cat → 本地生成追加行 → echo >> 远程
        let tmp = self.cat_to_temp(path.to_str().ok_or("invalid path")?)?;
        let src = self.local_source()?;
        src.rename_session(&tmp, name)?;
        let original = std::fs::read_to_string(path.to_str().ok_or("invalid path")?)
            .unwrap_or_default();
        let changed = std::fs::read_to_string(&tmp).unwrap_or_default();
        let _ = std::fs::remove_file(&tmp);
        let new_lines: Vec<&str> = changed
            .lines()
            .skip(original.lines().count())
            .collect();
        if new_lines.is_empty() {
            return Err("重命名失败：未产生新行".to_string());
        }
        for line in new_lines {
            self.ssh(&format!("echo {} >> {}", shell_quote(line), shell_quote(path.to_str().ok_or("invalid path")?)))?;
        }
        Ok(())
    }

    fn fork_session(&self, _project_key: &str, _source_id: &str, _title: &str) -> Result<String, String> {
        Err("远程主机暂不支持 fork 会话".to_string())
    }

    fn fork_session_before_user_turn(
        &self,
        _project_key: &str,
        _source_id: &str,
        _title: &str,
        _keep_user_turns: usize,
    ) -> Result<String, String> {
        Err("远程主机暂不支持 fork 会话".to_string())
    }

    fn trash_title(&self, path: &Path) -> String {
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    fn resume_command(&self, session_id: &str, _path: &str) -> AgentCommand {
        AgentCommand::new("ssh").arg(self.client.target()).arg(session_id)
    }

    fn new_session_command(&self) -> AgentCommand {
        AgentCommand::new("ssh").arg(self.client.target())
    }

    fn chat_slash_commands(&self, _cwd: &str) -> Vec<SlashCommand> {
        Vec::new()
    }

    fn image_src(&self, _block: &Value) -> Option<String> {
        None
    }

    // ─── 搜索 ──────────────────────────────────────────────────

    fn contains_text(&self, path: &str, q_lower: &str) -> bool {
        if self.is_opencode() {
            let Ok(sid) = crate::agents::opencode::session_id_of(path) else {
                return false;
            };
            // instr(lower(x), q) 与本地 contains_text 一致（ASCII 折叠，CJK 直接匹配）
            return match self.sqlite(&format!(
                "SELECT EXISTS(SELECT 1 FROM part WHERE session_id = {sid} AND instr(lower(data), {q}) > 0) AS hit",
                sid = sql_str(sid),
                q = sql_str(q_lower),
            )) {
                Ok(rows) => rows
                    .first()
                    .and_then(|row| row.get("hit").and_then(Value::as_bool))
                    .unwrap_or(false),
                Err(_) => false,
            };
        }
        let _ = q_lower;
        false
    }

    // ─── 删除 / 校验 ───────────────────────────────────────────

    fn hard_delete_session(&self, path: &Path) -> Result<(), String> {
        if self.is_opencode() {
            let sid = crate::agents::opencode::session_id_of(path.to_str().unwrap_or(""))?;
            self.client.sqlite_exec(
                opencode_db_expr(),
                &format!("DELETE FROM session WHERE id = {sid}", sid = sql_str(sid)),
            )?;
            return Ok(());
        }
        let p = shell_quote(path.to_str().ok_or("invalid path")?);
        self.ssh(&format!("rm -f {p}"))?;
        if let Some(parent) = path.parent() {
            let pp = shell_quote(parent.to_str().unwrap_or(""));
            let _ = self.ssh(&format!("rmdir {pp} 2>/dev/null"));
        }
        Ok(())
    }

    fn validate_session_path(&self, path: &Path) -> Result<(), String> {
        if self.is_opencode() {
            // opencode 是虚拟路径，本地即合法；真实存在性由数据库查询验证
            let _ = crate::agents::opencode::session_id_of(path.to_str().unwrap_or(""))?;
            return Ok(());
        }
        let p = shell_quote(path.to_str().ok_or("invalid path")?);
        let out = self.ssh(&format!("test -f {p} && echo ok"))?;
        if out.trim() == "ok" {
            Ok(())
        } else {
            Err("Session file does not exist".to_string())
        }
    }

    fn session_storage_unit(&self, path: &Path) -> Result<SessionStorageUnit, String> {
        self.validate_session_path(path)?;
        Ok(SessionStorageUnit {
            root_path: path.to_path_buf(),
            entry_relative_path: PathBuf::new(),
            kind: SessionStorageKind::File,
        })
    }

    fn validate_restore_target(
        &self,
        entry_path: &Path,
        root_path: &Path,
        kind: SessionStorageKind,
    ) -> Result<(), String> {
        if !entry_path.is_absolute() || !root_path.is_absolute() {
            return Err("Restore target must be an absolute path".to_string());
        }
        if kind != SessionStorageKind::File || entry_path != root_path {
            return Err("Invalid file-backed session restore target".to_string());
        }
        if !crate::util::is_jsonl(entry_path) {
            return Err("Restore target is not a JSONL file".to_string());
        }
        Ok(())
    }

    fn trash_metadata(&self, _unit: &SessionStorageUnit) -> Result<Value, String> {
        Ok(Value::Null)
    }

    fn before_soft_delete(&self, _unit: &SessionStorageUnit, _metadata: &Value) -> Result<(), String> {
        Ok(())
    }

    fn after_soft_delete(&self, _unit: &SessionStorageUnit, _metadata: &Value) -> Result<(), String> {
        Ok(())
    }

    fn after_restore(&self, _unit: &SessionStorageUnit, _metadata: &Value) -> Result<(), String> {
        Ok(())
    }

    fn parse_chat_line(&self, line: &str) -> ChatEvent {
        crate::agents::source(&self.agent)
            .map(|s| s.parse_chat_line(line))
            .unwrap_or(ChatEvent::Ignore)
    }

    fn chat_process_model(&self) -> ChatProcessModel {
        crate::agents::source(&self.agent)
            .map(|s| s.chat_process_model())
            .unwrap_or(ChatProcessModel::LongLivedStdin)
    }

    fn chat_command(
        &self,
        session_id: Option<&str>,
        permission_mode: &str,
        model: Option<&str>,
        effort: Option<&str>,
        fork: bool,
    ) -> Option<AgentCommand> {
        let local = crate::agents::source(&self.agent).ok()?;
        let local_cmd = local.chat_command(session_id, permission_mode, model, effort, fork)?;
        let remote_cmd = local_cmd.to_posix_shell();
        Some(
            AgentCommand::new("ssh")
                .arg("-o").arg("BatchMode=yes")
                .arg(self.client.target())
                .arg(format!("sh -lc {}", crate::remote::posix_quote(&remote_cmd))),
        )
    }

    fn chat_turn_command(
        &self,
        session_id: Option<&str>,
        prompt: &str,
        permission_mode: &str,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Option<AgentCommand> {
        let local = crate::agents::source(&self.agent).ok()?;
        let local_cmd = local.chat_turn_command(session_id, prompt, permission_mode, model, effort)?;
        let remote_cmd = local_cmd.to_posix_shell();
        Some(
            AgentCommand::new("ssh")
                .arg("-o").arg("BatchMode=yes")
                .arg(self.client.target())
                .arg(format!("sh -lc {}", crate::remote::posix_quote(&remote_cmd))),
        )
    }
}

/// SQL 字符串字面量（单引号转义 + 引号包裹）。
fn sql_str(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}
