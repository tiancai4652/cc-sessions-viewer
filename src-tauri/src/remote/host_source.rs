// SSH shell 命令实现的 SessionSource。
//
// 远程 = 同一数据源在远端，**复用本地 agent 解析代码**：
//   - 文件型 agent（claude/codex/grok/kimi/pi/agy）：远程读文件到本地临时文件 → 本地 agent 解析。
//   - opencode（SQLite 库）：远程 `sqlite3 -json` 执行与本地相同的 SQL → 结果传回本地解析。
// 交互（resume/chat/PTY）由"命令在远程执行"天然保证，实时性由"读/查在远程"保证。
//
// 远端 shell 方言自适应：POSIX（sh -lc）或 Windows PowerShell（-EncodedCommand）。
// 连接时自动探测，之后所有命令按方言执行。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;

use crate::agent_command::AgentCommand;
use crate::agents::pagination;
use crate::agents::{ChatEvent, ChatProcessModel, SessionSource, SessionStorageKind, SessionStorageUnit};
use crate::remote::ssh::{Dialect, SshClient};
use crate::remote::{posix_quote, powershell_quote};
use crate::stats::types::Turn;
use crate::types::{
    Msg, PiTreeNode, ProjectInfo, SessionMeta, SessionMsgPage, SessionPage, SlashCommand,
    UsageSummary,
};

/// 远程会话源：每个方法 = 一条 ssh 命令 + 可选本地解析。
pub struct HostSource {
    client: Arc<SshClient>,
    agent: String,
}

/// 每 agent 的根目录 shell 展开式（按方言）。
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

#[allow(dead_code)]
impl HostSource {
    pub fn new(client: Arc<SshClient>, agent: String) -> Self {
        Self { client, agent }
    }

    fn is_win(&self) -> bool {
        self.client.dialect() == Dialect::Windows
    }

    fn ssh(&self, cmd: &str) -> Result<String, String> {
        self.client.run(cmd)
    }

    /// 把 `$HOME/...` 或 `$env:USERPROFILE\...` 展开成绝对路径，路径分隔符统一 `/`。
    fn resolve_root(&self, expr: &str) -> Result<String, String> {
        let out = self.ssh(&format!("echo {expr}"))?;
        let abs = out.trim().replace('\\', "/");
        if abs.is_empty() {
            return Err(format!("无法解析远程路径: {expr}"));
        }
        Ok(abs)
    }

    fn sqlite(&self, sql: &str) -> Result<Vec<Value>, String> {
        self.client.sqlite(opencode_db_expr(self.is_win()), sql)
    }

    // ─── 方言感知高层原语 ────────────────────────────────────

    fn read_file(&self, path: &str) -> Result<String, String> {
        if self.is_win() {
            self.ssh(&format!("Get-Content -Raw -Encoding UTF8 -LiteralPath {}", powershell_quote(path)))
        } else {
            self.ssh(&format!("cat {}", posix_quote(path)))
        }
    }

    fn read_first_line(&self, path: &str) -> Result<String, String> {
        if self.is_win() {
            self.ssh(&format!("Get-Content -LiteralPath {} -TotalCount 1", powershell_quote(path)))
        } else {
            self.ssh(&format!("head -1 {}", posix_quote(path)))
        }
    }

    fn list_files(&self, root: &str, filter: &str) -> Result<String, String> {
        if self.is_win() {
            self.ssh(&format!(
                "Get-ChildItem -Path {} -Recurse -File -Filter {} | % {{ $_.FullName }}",
                powershell_quote(root), powershell_quote(filter)
            ))
        } else {
            self.ssh(&format!("find {root} -name {} 2>/dev/null", posix_quote(filter)))
        }
    }

    fn list_dirs(&self, root: &str) -> Result<String, String> {
        if self.is_win() {
            self.ssh(&format!("Get-ChildItem -Path {} -Directory | % {{ $_.FullName }}", powershell_quote(root)))
        } else {
            self.ssh(&format!("ls -d \"{root}\"/*/ 2>/dev/null"))
        }
    }

    fn stat_file(&self, path: &str) -> Result<(u64, u64), String> {
        let out = if self.is_win() {
            self.ssh(&format!(
                "$i=Get-Item -LiteralPath {}; \"{{0}}`t{{1}}\" -f [int64]($i.LastWriteTime.ToUniversalTime() - [datetime]'1970-01-01').TotalSeconds, $i.Length",
                powershell_quote(path)
            ))?
        } else {
            self.ssh(&format!(
                "stat -c '%Y\\t%s' {} 2>/dev/null || stat -f '%m\\t%z' {} 2>/dev/null",
                posix_quote(path), posix_quote(path)
            ))?
        };
        let parts: Vec<&str> = out.trim().split('\t').collect();
        let mtime = parts.first().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        let size = parts.get(1).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        Ok((mtime, size))
    }

    fn file_exists(&self, path: &str) -> Result<bool, String> {
        let out = if self.is_win() {
            self.ssh(&format!("if (Test-Path -LiteralPath {} -PathType Leaf) {{ 'ok' }}", powershell_quote(path)))
        } else {
            self.ssh(&format!("test -f {} && echo ok", posix_quote(path)))
        }?;
        Ok(out.trim() == "ok")
    }

    fn append_line(&self, path: &str, line: &str) -> Result<(), String> {
        if self.is_win() {
            self.ssh(&format!("Add-Content -LiteralPath {} -Value {} -Encoding UTF8", powershell_quote(path), powershell_quote(line)))?;
        } else {
            self.ssh(&format!("echo {} >> {}", posix_quote(line), posix_quote(path)))?;
        }
        Ok(())
    }

    fn remove_file(&self, path: &str) -> Result<(), String> {
        if self.is_win() {
            self.ssh(&format!("Remove-Item -Force -LiteralPath {}", powershell_quote(path)))?;
        } else {
            self.ssh(&format!("rm -f {}", posix_quote(path)))?;
        }
        Ok(())
    }

    fn remove_dir_if_empty(&self, path: &str) {
        if self.is_win() {
            let _ = self.ssh(&format!("Remove-Item -LiteralPath {} -ErrorAction SilentlyContinue", powershell_quote(path)));
        } else {
            let _ = self.ssh(&format!("rmdir {} 2>/dev/null", posix_quote(path)));
        }
    }

    /// 提取 session 标题（最后一个 custom-title 字段）。
    fn extract_title(&self, path: &str) -> Result<String, String> {
        if self.is_win() {
            self.ssh(&format!(
                "$c=Get-Content -Raw -Encoding UTF8 -LiteralPath {}; \
                 $ms=[regex]::Matches($c, '\"custom-title\":\"[^\"]*\"'); \
                 if ($ms.Count) {{ $ms[$ms.Count-1].Value }}",
                powershell_quote(path)
            ))
        } else {
            self.ssh(&format!("head -c 8192 {} 2>/dev/null | grep -o '\"custom-title\":\"[^\"]*\"' | tail -1 | head -c 200", posix_quote(path)))
        }
    }

    /// 提取第一个 text 内容（fallback 标题）。
    fn extract_text(&self, path: &str) -> Result<String, String> {
        if self.is_win() {
            self.ssh(&format!(
                "$c=Get-Content -Raw -Encoding UTF8 -LiteralPath {}; \
                 $m=[regex]::Match($c, '\"text\":\"[^\"]*\"'); \
                 if ($m.Success) {{ $m.Value }}",
                powershell_quote(path)
            ))
        } else {
            self.ssh(&format!("head -c 4096 {} 2>/dev/null | grep -o '\"text\":\"[^\"]*\"' | head -1 | head -c 100", posix_quote(path)))
        }
    }

    // ─── 已有辅助 ────────────────────────────────────────────

    /// cat 远程文件到本地临时文件，返回路径。用完应清理。
    fn cat_to_temp(&self, path: &str) -> Result<PathBuf, String> {
        let mut tmp = std::env::temp_dir();
        tmp.push(format!("cc-sv-remote-{}-{}", std::process::id(), uuid::Uuid::new_v4()));
        let content = self.read_file(path)?;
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

    // ─── opencode 远程实现 ──────────────────────────────────

    fn opencode_list_projects(&self, include_archived: bool) -> Result<Vec<ProjectInfo>, String> {
        let sql = crate::agents::opencode::LIST_PROJECTS_SQL.replace("(1 OR", &format!("({} OR", include_archived));
        let rows = self.sqlite(&sql)?;
        let mut out = Vec::new();
        for row in rows {
            let id = row_str(&row, "id").unwrap_or("").to_string();
            let worktree = row_str(&row, "worktree").unwrap_or("").to_string();
            let count = row_i64(&row, "session_count").max(0) as usize;
            let last = row_i64(&row, "last_modified");
            if count == 0 { continue; }
            // `global` 是 opencode 的"未归类"大杂烩（worktree="/" 无意义），
            // 会话由下方按 directory 拆分展示，整行隐藏（与本地一致）。
            if id == crate::agents::opencode::GLOBAL_PROJECT_ID { continue; }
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
        // `global` 会话按 directory 拆成伪项目；目录已被真实项目占用的跳过
        // （那些会话已计入真实项目计数，list_sessions 也按同一收养语义返回）。
        let arch = if include_archived { "1" } else { "0" };
        let split_sql = format!(
            "SELECT s.directory AS dir, COUNT(s.id) AS n, MAX(s.time_updated) AS last \
             FROM session s WHERE s.project_id = {gid} AND s.parent_id IS NULL \
               AND ({arch} OR s.time_archived IS NULL) GROUP BY s.directory",
            gid = sql_str(crate::agents::opencode::GLOBAL_PROJECT_ID),
            arch = arch,
        );
        for row in self.sqlite(&split_sql)? {
            let dir = row_str(&row, "dir").unwrap_or("").to_string();
            let n = row_i64(&row, "n").max(0) as usize;
            let last = row_i64(&row, "last").max(0) as u64;
            if n == 0 { continue; }
            let display = if dir.is_empty() { "(unknown directory)".to_string() } else { dir.clone() };
            if out.iter().any(|p| p.display_path == display) { continue; }
            out.push(ProjectInfo {
                dir_name: format!("{}{}", crate::agents::opencode::GLOBAL_DIR_PREFIX, dir),
                display_path: display,
                session_count: n,
                last_modified: last,
                exists: true,
                bookmarked: false,
                parent_dir_name: None,
                worktree_name: None,
            });
        }
        out.sort_by_key(|p| std::cmp::Reverse(p.last_modified));
        Ok(out)
    }

    fn opencode_list_sessions(&self, project_key: &str, offset: usize, limit: usize, include_archived: bool) -> Result<SessionPage, String> {
        let cols = crate::agents::opencode::SESSION_COLS;
        let arch = if include_archived { "1" } else { "0" };
        let gid = crate::agents::opencode::GLOBAL_PROJECT_ID;
        // 与本地 list_sessions_impl 同一语义：真实项目并入同目录的 global 会话；
        // 伪项目 `global:<dir>` 作为 project_id 永不命中，按目录过滤 global 会话。
        let base = format!("s.project_id = {}", sql_str(project_key));
        let adopt = match crate::agents::opencode::global_dir_of(project_key).map(str::to_string) {
            Some(dir) => Some(format!(
                "(s.project_id = {gid} AND s.directory = {dir})",
                gid = sql_str(gid),
                dir = sql_str(&dir),
            )),
            None => {
                let wt = self
                    .sqlite(&format!(
                        "SELECT worktree FROM project WHERE id = {}",
                        sql_str(project_key)
                    ))?
                    .first()
                    .and_then(|r| row_str(r, "worktree").map(str::to_string))
                    .unwrap_or_default();
                if wt.is_empty() {
                    None
                } else {
                    Some(format!(
                        "(s.project_id = {gid} AND s.directory = {wt})",
                        gid = sql_str(gid),
                        wt = sql_str(&wt),
                    ))
                }
            }
        };
        let scope = match adopt {
            Some(a) => format!("({base} OR {a})", base = base, a = a),
            None => base,
        };
        let count_sql = format!("SELECT COUNT(*) FROM session s WHERE {scope} AND s.parent_id IS NULL AND ({arch} OR s.time_archived IS NULL)");
        let total: i64 = self.sqlite(&count_sql)?.first().and_then(|r| r.get("COUNT(*)").and_then(Value::as_i64)).unwrap_or(0);
        let list_sql = format!("SELECT {cols} FROM session s WHERE {scope} AND s.parent_id IS NULL AND ({arch} OR s.time_archived IS NULL) ORDER BY s.time_updated DESC LIMIT {limit} OFFSET {offset}");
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

    fn codex_list_sessions(&self, cwd: &str, offset: usize, limit: usize, _include_internal: bool, _include_archived: bool) -> Result<SessionPage, String> {
        let root = agent_root("codex", self.is_win());
        // 单条脚本：读所有 rollout 首行 JSON 提取 cwd/id + stat，一次往返。
        // 输出 `cwd\t id\t mtime_s\t size`，仅含首行能解析出 id 的文件。
        let out = if self.is_win() {
            self.ssh(&format!(
                "Get-ChildItem -Path \"{root}\" -Recurse -File -Filter 'rollout-*.jsonl' -ErrorAction SilentlyContinue | % {{ \
                 $first=Get-Content -LiteralPath $_.FullName -TotalCount 1 -ErrorAction SilentlyContinue; \
                 if (-not $first) {{ return }}; \
                 try {{ $j=$first | ConvertFrom-Json }} catch {{ return }}; \
                 $cw=$j.payload.cwd; $id=$j.payload.id; \
                 if (-not $id) {{ return }}; \
                 $t=[int64]($_.LastWriteTime.ToUniversalTime() - [datetime]'1970-01-01').TotalSeconds; \
                 \"{{0}}`t{{1}}`t{{2}}`t{{3}}\" -f $cw, $id, $t, $_.Length }}"
            ))?
        } else {
            self.ssh(&format!(
                "find {root} -name 'rollout-*.jsonl' 2>/dev/null | while read -r f; do \
                 h=$(head -1 \"$f\" 2>/dev/null); \
                 id=$(echo \"$h\" | sed -n 's/.*\"id\":\"\\([^\"]*\\)\".*/\\1/p'); \
                 [ -n \"$id\" ] || continue; \
                 cw=$(echo \"$h\" | sed -n 's/.*\"cwd\":\"\\([^\"]*\\)\".*/\\1/p'); \
                 m=$(stat -c '%Y' \"$f\" 2>/dev/null || stat -f '%m' \"$f\"); \
                 s=$(stat -c '%s' \"$f\" 2>/dev/null || stat -f '%z' \"$f\"); \
                 printf '%s\\t%s\\t%s\\t%s\\n' \"$cw\" \"$id\" \"$m\" \"$s\"; done"
            ))?
        };
        let mut matched: Vec<(String, u64, u64, String)> = Vec::new();
        for line in out.lines() {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() < 4 { continue; }
            if parts[0] != cwd { continue; }
            let id = parts[1].to_string();
            let mtime = parts[2].parse::<u64>().unwrap_or(0) * 1000;
            let size = parts[3].parse::<u64>().unwrap_or(0);
            matched.push((id.clone(), mtime, size, format!("{root}/{id}.jsonl")));
        }
        matched.sort_by_key(|m| std::cmp::Reverse(m.1));
        let total = matched.len();
        let page = matched.into_iter().skip(offset).take(limit).map(|(id, mtime, size, path)| {
            SessionMeta {
                id: id.clone(), file_name: format!("{id}.jsonl"), path,
                title: String::new(), cwd: Some(cwd.to_string()), created: None,
                modified: mtime, size, message_count: 0, pi_branch_count: None,
                pi_entry_count: None, codex_app_list_rank: None,
                codex_app_list_scanned: 0, codex_app_first_page_size: 0,
                codex_app_first_page_position: 0, codex_internal: false, codex_archived: false,
            }
        }).collect();
        Ok(SessionPage { total, sessions: page })
    }

    fn codex_list_projects(&self, _include_internal: bool, _include_archived: bool) -> Result<Vec<ProjectInfo>, String> {
        let root = agent_root("codex", self.is_win());
        // 单条脚本：遍历 rollout，按首行 cwd 聚合 count/last_mtime，一次往返。
        // 输出 `cwd\t count\t last_mtime_s`（cwd 可能为 "(未知目录)"）。
        let out = if self.is_win() {
            self.ssh(&format!(
                "Get-ChildItem -Path \"{root}\" -Recurse -File -Filter 'rollout-*.jsonl' -ErrorAction SilentlyContinue | % {{ \
                 $first=Get-Content -LiteralPath $_.FullName -TotalCount 1 -ErrorAction SilentlyContinue; \
                 if (-not $first) {{ return }}; \
                 try {{ $j=$first | ConvertFrom-Json }} catch {{ return }}; \
                 $cw=$j.payload.cwd; if (-not $cw) {{ $cw='(未知目录)' }}; \
                 \"{{0}}`t{{1}}\" -f $cw, [int64]($_.LastWriteTime.ToUniversalTime() - [datetime]'1970-01-01').TotalSeconds }}"
            ))?
        } else {
            self.ssh(&format!(
                "find {root} -name 'rollout-*.jsonl' 2>/dev/null | while read -r f; do \
                 h=$(head -1 \"$f\" 2>/dev/null); \
                 cw=$(echo \"$h\" | sed -n 's/.*\"cwd\":\"\\([^\"]*\\)\".*/\\1/p'); \
                 [ -n \"$cw\" ] || cw='(未知目录)'; \
                 m=$(stat -c '%Y' \"$f\" 2>/dev/null || stat -f '%m' \"$f\"); \
                 printf '%s\\t%s\\n' \"$cw\" \"$m\"; done"
            ))?
        };
        let mut map: std::collections::HashMap<String, (usize, u64)> = Default::default();
        for line in out.lines() {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() < 2 { continue; }
            let cwd = parts[0].to_string();
            let mtime = parts[1].parse::<u64>().unwrap_or(0);
            let entry = map.entry(cwd).or_insert((0, 0));
            entry.0 += 1;
            if mtime > entry.1 { entry.1 = mtime; }
        }
        let mut out: Vec<ProjectInfo> = map.into_iter().map(|(cwd, (count, last))| ProjectInfo {
            dir_name: cwd.clone(), display_path: cwd, session_count: count,
            last_modified: last * 1000, exists: true, bookmarked: false,
            parent_dir_name: None, worktree_name: None,
        }).collect();
        out.sort_by_key(|p| std::cmp::Reverse(p.last_modified));
        Ok(out)
    }

    fn opencode_read_session(&self, path: &str) -> Result<Vec<Msg>, String> {
        let sid = crate::agents::opencode::session_id_of(path)?.to_string();
        let sid_sql = sql_str(&sid);
        let messages = self.sqlite(&format!("{} WHERE session_id = {sid_sql} ORDER BY time_created, id", crate::agents::opencode::READ_MESSAGES_SQL_BASE))?;
        let parts_rows = self.sqlite(&format!("{} WHERE session_id = {sid_sql} ORDER BY time_created, id", crate::agents::opencode::READ_PARTS_SQL_BASE))?;
        let mut parts: std::collections::HashMap<String, Vec<Value>> = Default::default();
        for row in parts_rows {
            let mid = row_str(&row, "message_id").unwrap_or("").to_string();
            let data = row_str(&row, "data").unwrap_or("");
            if let Ok(v) = serde_json::from_str::<Value>(data) { parts.entry(mid).or_default().push(v); }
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

    /// 远程 opencode SQL 分页：与本地 [`crate::agents::opencode::read_page`] 同一套
    /// 分页数学（[`page_from_desc_rows`]）+ 同一份 [`read_from_data`] 装配，只碰本页
    /// 消息及其 parts 的行。游标无效回落尾页。
    fn opencode_read_page(
        &self,
        path: &str,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<SessionMsgPage, String> {
        let sid = crate::agents::opencode::session_id_of(path)?;
        let sid_sql = sql_str(sid);
        let fetch = limit.saturating_add(1);
        let where_clause = match crate::agents::opencode::parse_msg_cursor(cursor.unwrap_or("")) {
            None => format!("WHERE session_id = {sid_sql}"),
            Some((t, id)) => format!(
                "WHERE session_id = {sid_sql} AND (time_created < {t} OR (time_created = {t} AND id < {}))",
                sql_str(id)
            ),
        };
        // sqlite3 -json 零行时无输出 → sqlite() 报错；「翻到头」与「库暂不可读」都按
        // 空页处理（后者下一次翻页自然重试），不给用户报错页。
        let rows = match self.sqlite(&format!(
            "SELECT id, data, time_created FROM message {where_clause} ORDER BY time_created DESC, id DESC LIMIT {fetch}"
        )) {
            Ok(rows) => rows,
            Err(_) => Vec::new(),
        };
        let mut msgs: Vec<(String, Value, i64)> = Vec::new();
        for row in &rows {
            let mid = row_str(row, "id").unwrap_or("").to_string();
            let data = row_str(row, "data").unwrap_or("");
            let t = row_i64(row, "time_created");
            let env = serde_json::from_str::<Value>(data).unwrap_or(Value::Null);
            msgs.push((mid, env, t));
        }
        let (page_msgs, has_older, cursor) = crate::agents::opencode::page_from_desc_rows(msgs, limit);
        let ids: Vec<String> = page_msgs.iter().map(|(id, _, _)| id.clone()).collect();
        let mut parts: std::collections::HashMap<String, Vec<Value>> = Default::default();
        if !ids.is_empty() {
            let id_list = ids.iter().map(|id| sql_str(id)).collect::<Vec<_>>().join(",");
            if let Ok(part_rows) = self.sqlite(&format!(
                "SELECT message_id, data FROM part WHERE session_id = {sid_sql} AND message_id IN ({id_list}) ORDER BY time_created, id"
            )) {
                for row in part_rows {
                    let mid = row_str(&row, "message_id").unwrap_or("").to_string();
                    let data = row_str(&row, "data").unwrap_or("");
                    if let Ok(v) = serde_json::from_str::<Value>(data) { parts.entry(mid).or_default().push(v); }
                }
            }
        }
        let mut messages = crate::agents::opencode::read_from_data(page_msgs, parts)?;
        crate::agents::pagination::truncate_msg_payloads(&mut messages);
        Ok(SessionMsgPage { messages, has_older, cursor })
    }
}

/// SQL 字符串字面量（单引号转义 + 包裹）。
fn sql_str(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}
fn row_str<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str)
}
fn row_i64(row: &Value, key: &str) -> i64 {
    row.get(key).and_then(Value::as_i64).unwrap_or_else(|| row.get(key).and_then(Value::as_u64).unwrap_or(0) as i64)
}

#[cfg(test)]
mod windows_integration_tests {
    use super::*;

    /// 真实连一台 Windows 目标做 list_projects / list_sessions 冒烟（`cargo test -- --ignored --nocapture`）。
    /// 通过 `REMOTE_WIN_TARGET`（如 `administrator@100.103.95.80`）指定目标。
    #[test]
    #[ignore]
    fn windows_full_connect_smoke() {
        let Ok(target) = std::env::var("REMOTE_WIN_TARGET") else {
            eprintln!("SKIP: set REMOTE_WIN_TARGET=user@host");
            return;
        };
        let client = Arc::new(SshClient::connect(&target, None).expect("connect"));
        eprintln!("dialect={:?}", client.dialect());
        // 复刻 host_connect 的 agent 探测逻辑
        let win = client.dialect() == Dialect::Windows;
        let mut agents: Vec<String> = Vec::new();
        for name in ["claude", "codex", "grok", "kimicode", "pi", "agy", "opencode"] {
            if name == "opencode" {
                let db = if win { "$env:LOCALAPPDATA\\opencode\\opencode.db" } else { "${XDG_DATA_HOME:-$HOME/.local/share}/opencode/opencode.db" };
                let probe = if win { format!("if (Test-Path -LiteralPath \"{db}\") {{ 'ok' }}") } else { format!("test -f {db} && echo ok") };
                if let Ok(out) = client.run(&probe) { if out.trim() == "ok" { agents.push(name.to_string()); } }
                continue;
            }
            let root = agent_root(name, win);
            if root.is_empty() { continue; }
            let probe = if win {
                format!("if (Test-Path -LiteralPath \"{root}\") {{ (Get-ChildItem -LiteralPath \"{root}\" -Directory | Select-Object -First 1).FullName }}")
            } else {
                format!("ls -d \"{root}\"/*/ 2>/dev/null | head -1")
            };
            if let Ok(out) = client.run(&probe) { if !out.trim().is_empty() { agents.push(name.to_string()); } }
        }
        eprintln!("probed agents = {agents:?}");
        // 注册进 CONNECTIONS 并逐个 list_projects
        {
            let mut conns = crate::remote::connections().lock().expect("lock");
            conns.insert("test-host".to_string(), Arc::clone(&client));
        }
        for a in &agents {
            let src = crate::remote::host_source("test-host", a).expect("host_source");
            match src.list_projects(false, false) {
                Ok(p) => eprintln!("[{a}] list_projects OK: {} projects", p.len()),
                Err(e) => eprintln!("[{a}] list_projects ERROR: {e}"),
            }
        }
    }

    #[test]
    #[ignore]
    fn windows_list_projects_smoke() {
        let Ok(target) = std::env::var("REMOTE_WIN_TARGET") else {
            eprintln!("SKIP: set REMOTE_WIN_TARGET=user@host");
            return;
        };
        let client = Arc::new(SshClient::connect(&target, None).expect("connect"));
        eprintln!("dialect={:?}", client.dialect());
        for agent in ["claude", "codex", "grok", "opencode"] {
            let src = HostSource::new(Arc::clone(&client), agent.to_string());
            match src.list_projects(false, false) {
                Ok(p) => {
                    eprintln!("[{agent}] list_projects OK: {} projects", p.len());
                    // 取第一个项目调 list_sessions
                    if let Some(first) = p.first() {
                        match src.list_sessions(&first.dir_name, 0, 5, false, false) {
                            Ok(page) => eprintln!("  -> list_sessions({}) OK: {} total", first.dir_name, page.total),
                            Err(e) => eprintln!("  -> list_sessions({}) ERROR: {e}", first.dir_name),
                        }
                    }
                }
                Err(e) => eprintln!("[{agent}] list_projects ERROR: {e}"),
            }
        }
    }
}

// ─── SessionSource 实现 ─────────────────────────────────────────

impl SessionSource for HostSource {
    fn name(&self) -> &'static str { "remote" }

    fn list_projects(&self, include_codex_internal: bool, include_codex_archived: bool) -> Result<Vec<ProjectInfo>, String> {
        if self.is_opencode() { return self.opencode_list_projects(include_codex_archived); }
        if self.agent == "codex" { return self.codex_list_projects(include_codex_internal, include_codex_archived); }
        let root = agent_root(&self.agent, self.is_win());
        if root.is_empty() { return Err("此 agent 暂不支持远程浏览".into()); }
        // 单条脚本：遍历所有项目目录，每个项目 count + last_mtime，一次往返。
        let out = if self.is_win() {
            self.ssh(&format!(
                "Get-ChildItem -Path \"{root}\" -Directory -ErrorAction SilentlyContinue | % {{ \
                 $p = $_.FullName; \
                 $fs = Get-ChildItem -LiteralPath $p -Recurse -File -Filter '*.jsonl' -ErrorAction SilentlyContinue; \
                 $c = @($fs).Count; \
                 if ($c -gt 0) {{ \
                   $last = 0; \
                   foreach ($f in $fs) {{ \
                     $t = [int64]($f.LastWriteTime.ToUniversalTime() - [datetime]'1970-01-01').TotalSeconds; \
                     if ($t -gt $last) {{ $last = $t }} \
                   }}; \
                   \"{{0}}`t{{1}}`t{{2}}\" -f $_.Name, $c, $last \
                 }} \
               }}"
            ))?
        } else {
            self.ssh(&format!(
                "for d in {root}/*/; do \
                 [ -d \"$d\" ] || continue; \
                 n=0; last=0; \
                 while IFS= read -r f; do \
                   n=$((n+1)); \
                   m=$(stat -c '%Y' \"$f\" 2>/dev/null || stat -f '%m' \"$f\" 2>/dev/null); \
                   [ \"$m\" -gt \"$last\" ] && last=$m; \
                 done < <(find \"$d\" -name '*.jsonl' 2>/dev/null); \
                 [ \"$n\" -gt 0 ] || continue; \
                 printf '%s\\t%s\\t%s\\n' \"$(basename \"$d\")\" \"$n\" \"$last\"; \
                 done"
            ))?
        };
        let mut projects = Vec::new();
        for line in out.lines() {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() < 3 { continue; }
            let dir_name = parts[0].to_string();
            let count: usize = parts[1].parse().unwrap_or(0);
            let last: u64 = parts[2].parse().unwrap_or(0);
            if count == 0 { continue; }
            let display_path = if self.agent == "claude" { dir_name.replace('-', "/") } else { dir_name.clone() };
            projects.push(ProjectInfo { dir_name, display_path, session_count: count, last_modified: last * 1000, exists: true, bookmarked: false, parent_dir_name: None, worktree_name: None });
        }
        projects.sort_by_key(|p| std::cmp::Reverse(p.last_modified));
        let _ = (include_codex_internal, include_codex_archived);
        Ok(projects)
    }

    fn list_sessions(&self, project_key: &str, offset: usize, limit: usize, include_codex_internal: bool, include_codex_archived: bool) -> Result<SessionPage, String> {
        if self.is_opencode() { return self.opencode_list_sessions(project_key, offset, limit, include_codex_archived); }
        if self.agent == "codex" { return self.codex_list_sessions(project_key, offset, limit, include_codex_internal, include_codex_archived); }
        let root = agent_root(&self.agent, self.is_win());
        let dir = format!("{root}/{project_key}");
        // 单条脚本：列出所有 jsonl + mtime + size + id + 标题，一次往返。
        // 输出 `mtime_s\t size\t id\t title_raw`（title_raw 可能为空）。
        let out = if self.is_win() {
            self.ssh(&format!(
                "Get-ChildItem -Path \"{dir}\" -Recurse -File -Filter '*.jsonl' -ErrorAction SilentlyContinue | % {{ \
                 $id=[IO.Path]::GetFileNameWithoutExtension($_.FullName); \
                 $t=[int64]($_.LastWriteTime.ToUniversalTime() - [datetime]'1970-01-01').TotalSeconds; \
                 $v=''; \
                 try {{ \
                   $sr=New-Object System.IO.StreamReader($_.FullName,[System.Text.Encoding]::UTF8); \
                   $buf=New-Object char[] 8192; $n=$sr.Read($buf,0,8192); $sr.Dispose(); \
                   if ($n -gt 0) {{ \
                     $c = -join $buf[0..($n-1)]; \
                     $ms=[regex]::Matches($c, '\"custom-title\":\"[^\"]*\"'); \
                     if ($ms.Count) {{ $v=$ms[$ms.Count-1].Value }} \
                     elseif ($c -match '\"text\":\"[^\"]*\"') {{ $v=$matches[0] }} \
                   }} \
                 }} catch {{}}; \
                 \"{{0}}`t{{1}}`t{{2}}`t{{3}}\" -f $t, $_.Length, $id, $v }}"
            ))?
        } else {
            self.ssh(&format!(
                "find {dir} -name '*.jsonl' 2>/dev/null | while read -r f; do \
                 m=$(stat -c '%Y' \"$f\" 2>/dev/null || stat -f '%m' \"$f\"); \
                 s=$(stat -c '%s' \"$f\" 2>/dev/null || stat -f '%z' \"$f\"); \
                 id=$(basename \"$f\" .jsonl); \
                 t=$(head -c 8192 \"$f\" 2>/dev/null | grep -o '\"custom-title\":\"[^\"]*\"' | tail -1); \
                 if [ -z \"$t\" ]; then t=$(head -c 4096 \"$f\" 2>/dev/null | grep -o '\"text\":\"[^\"]*\"' | head -1); fi; \
                 printf '%s\\t%s\\t%s\\t%s\\n' \"$m\" \"$s\" \"$id\" \"$t\"; done"
            ))?
        };
        let mut sessions = Vec::new();
        for line in out.lines() {
            let mut parts = line.splitn(4, '\t');
            let mtime_s = parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            let size = parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            let id = parts.next().unwrap_or("").to_string();
            let title_raw = parts.next().unwrap_or("");
            let file_name = format!("{id}.jsonl");
            let path = format!("{dir}/{file_name}");
            let title = if !title_raw.is_empty() {
                let raw = title_raw.trim();
                if raw.starts_with("\"custom-title\":\"") {
                    raw.trim_start_matches("\"custom-title\":\"").trim_end_matches('"').to_string()
                } else if raw.starts_with("\"text\":\"") {
                    crate::util::clean_title(raw.trim_start_matches("\"text\":\"").trim_end_matches('"'))
                } else {
                    String::new()
                }
            } else { String::new() };
            sessions.push(SessionMeta {
                id, file_name, path, title, cwd: None, created: None,
                modified: mtime_s * 1000, size, message_count: 0, pi_branch_count: None,
                pi_entry_count: None, codex_app_list_rank: None, codex_app_list_scanned: 0,
                codex_app_first_page_size: 0, codex_app_first_page_position: 0,
                codex_internal: false, codex_archived: false,
            });
        }
        sessions.sort_by_key(|s| std::cmp::Reverse(s.modified));
        let total = sessions.len();
        let page: Vec<SessionMeta> = sessions.into_iter().skip(offset).take(limit).collect();
        let _ = (include_codex_internal, include_codex_archived);
        Ok(SessionPage { total, sessions: page })
    }

    fn read_session(&self, path: &str) -> Result<Vec<Msg>, String> {
        self.read_session_at(path, None)
    }

    /// 远程 mtime（毫秒）。用于 watch 轮询预检：文件未变时跳过全量读取，
    /// 避免每 2 秒重传整个会话文件。
    fn source_mtime(&self, path: &str) -> u64 {
        if self.is_opencode() {
            // opencode 是数据库，无文件 mtime 可依赖，返回 0（每次都重读，安全）。
            return 0;
        }
        self.stat_file(path).map(|(mt, _)| mt * 1000).unwrap_or(0)
    }

    /// 远程单会话最近活动时间（毫秒）。文件型 = 远程文件 mtime；opencode =
    /// 远端 sqlite 的 `session.time_updated`（一次 ssh sqlite3 往返）。
    fn session_activity_mtime(&self, path: &str) -> u64 {
        if self.is_opencode() {
            let Ok(sid) = crate::agents::opencode::session_id_of(path) else {
                return 0;
            };
            let sql = format!(
                "SELECT time_updated FROM session WHERE id = {};",
                sql_str(sid)
            );
            let Ok(rows) = self.sqlite(&sql) else {
                return 0;
            };
            return rows
                .first()
                .and_then(|r| r.get("time_updated").and_then(|v| v.as_i64()))
                .map(|v| v.max(0) as u64)
                .unwrap_or(0);
        }
        self.stat_file(path).map(|(mt, _)| mt * 1000).unwrap_or(0)
    }

    fn read_session_at(&self, path: &str, _leaf_id: Option<&str>) -> Result<Vec<Msg>, String> {
        if self.is_opencode() { return self.opencode_read_session(path); }
        self.with_temp(path, |path, tmp| {
            let src = crate::agents::source(&self.agent)?;
            src.read_session(tmp.to_str().unwrap_or(path))
        })
    }

    /// 远程分页读取：与本地共享同一字节窗口引擎（`agents::pagination`），取字节这一层
    /// 换成 ssh 窗口（`tail -c +N | head -c L`），避免整文件 cat/scp 中转。只有 POSIX
    /// 文件型 + 已适配共享行解析的 agent（claude/codex/grok）走窗口路径；opencode 走
    /// 远程 sqlite3 分页（与本地同一套分页数学）；其余回落全量读取（与旧行为一致），
    /// 正确性优先。
    fn read_session_page(
        &self,
        path: &str,
        leaf_id: Option<&str>,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<SessionMsgPage, String> {
        // 逐 agent 选共享行解析器（与本地同一份）；未适配的 agent 回落全量读取。
        let fallback = || -> Result<SessionMsgPage, String> {
            let messages = self.read_session_at(path, leaf_id)?;
            Ok(SessionMsgPage { messages, has_older: false, cursor: None })
        };
        if self.is_opencode() {
            return self.opencode_read_page(path, limit, cursor);
        }
        if self.is_win() || leaf_id.is_some() {
            return fallback();
        }
        let (mtime_s, size) = self.stat_file(path)?;
        let mtime_ms = mtime_s * 1000;
        // ns 必须含主机 + agent：远程与本地、不同远程、不同 agent 的同路径互不污染。
        let ns = format!("remote:{}:{}", self.client.target(), self.agent);
        // ssh 通道按 UTF-8 文本回传（lossy）。窗口起点总是对齐到行边界（半行被丢弃），
        // 保留部分都是完整行、合法 UTF-8，lossy 替换只发生在被丢弃的半行里。
        let quoted = posix_quote(path);
        let fetch = |start: u64, len: u64| -> Result<Vec<u8>, String> {
            // tail -c +N 是 1-based；管道末段是 head，退出码 0（tail 的 SIGPIPE 不影响）。
            let out = self.ssh(&format!(
                "tail -c +{} {} 2>/dev/null | head -c {}",
                start.saturating_add(1),
                quoted,
                len
            ))?;
            Ok(out.into_bytes())
        };
        match self.agent.as_str() {
            "claude" => {
                let mut parse = |lines: &[&str]| crate::agents::claude::parse_page_lines(lines);
                pagination::read_page_with_cache(&ns, path, size, mtime_ms, limit, cursor, &mut parse, &fetch)
            }
            "codex" => {
                let mut parse = |lines: &[&str]| crate::agents::codex::parse_page_lines(lines);
                pagination::read_page_with_cache(&ns, path, size, mtime_ms, limit, cursor, &mut parse, &fetch)
            }
            "grok" => {
                let fallback_model = crate::agents::grok::summary_model_for_updates(Path::new(path));
                let mut parse = move |lines: &[&str]| {
                    crate::agents::grok::grok_parse_updates_lines(
                        lines.iter().copied(),
                        fallback_model.clone(),
                    )
                };
                pagination::read_page_with_cache(&ns, path, size, mtime_ms, limit, cursor, &mut parse, &fetch)
            }
            _ => fallback(),
        }
    }

    fn session_tree(&self, _path: &str) -> Result<Vec<PiTreeNode>, String> { Err("远程主机不支持会话树".into()) }
    fn session_export_json(&self, _path: &str, _leaf_id: Option<&str>) -> Result<String, String> { Err("远程主机不支持原始会话导出".into()) }

    fn usage_summary(&self, path: &str) -> Result<UsageSummary, String> {
        if self.is_opencode() {
            let sid = crate::agents::opencode::session_id_of(path)?;
            let rows = self.sqlite(&format!("{} WHERE id = {}", crate::agents::opencode::USAGE_SQL_BASE, sql_str(sid)))?;
            let Some(row) = rows.first() else { return Ok(UsageSummary::default()); };
            return Ok(UsageSummary { input_tokens: row_i64(row, "tokens_input").max(0) as u64, output_tokens: row_i64(row, "tokens_output").max(0) as u64, reasoning_output_tokens: row_i64(row, "tokens_reasoning").max(0) as u64, cache_read_input_tokens: row_i64(row, "tokens_cache_read").max(0) as u64, cache_creation_input_tokens: row_i64(row, "tokens_cache_write").max(0) as u64, cache_creation_1h_input_tokens: 0, total: 0 }.finalize());
        }
        self.with_temp(path, |_path, tmp| crate::agents::session_usage(&*self.local_source()?, tmp.to_str().ok_or("bad path")?))
    }

    fn context_usage(&self, path: &str) -> Result<UsageSummary, String> {
        if self.is_opencode() {
            let sid = crate::agents::opencode::session_id_of(path)?;
            let rows = self.sqlite(&format!("{} WHERE session_id = {} ORDER BY time_created DESC, id DESC LIMIT 50", crate::agents::opencode::CONTEXT_USAGE_SQL_BASE, sql_str(sid)))?;
            for row in rows {
                let Ok(env) = serde_json::from_str::<Value>(row_str(&row, "data").unwrap_or("")) else { continue; };
                if env.get("role").and_then(Value::as_str) != Some("assistant") { continue; }
                if let Some(t) = env.get("tokens") { let u = crate::agents::opencode::usage_from_tokens(t); if u.total > 0 { return Ok(u); } }
            }
            return Ok(UsageSummary::default());
        }
        self.with_temp(path, |_path, tmp| self.local_source()?.context_usage(tmp.to_str().ok_or("bad path")?))
    }

    fn last_prompt(&self, path: &str) -> Result<Option<String>, String> {
        if self.is_opencode() {
            let sid = crate::agents::opencode::session_id_of(path)?;
            let rows = self.sqlite(&format!("{} WHERE m.session_id = {sid} AND json_extract(m.data, '$.role') = 'user' AND json_extract(p.data, '$.type') = 'text' ORDER BY m.time_created DESC LIMIT 10", crate::agents::opencode::LAST_USER_TEXT_SQL_BASE, sid = sql_str(sid)))?;
            for row in rows {
                let raw = row_str(&row, "data").unwrap_or("");
                let Ok(v) = serde_json::from_str::<Value>(raw) else { continue; };
                let text = v.get("text").and_then(Value::as_str).unwrap_or("");
                if crate::agents::opencode::is_system_text(text) || crate::agents::opencode::is_injected_context_text(text) { continue; }
                let t = crate::util::truncate_subtitle(text);
                return Ok(if t.is_empty() { None } else { Some(t) });
            }
            return Ok(None);
        }
        self.with_temp(path, |_path, tmp| self.local_source()?.last_prompt(tmp.to_str().ok_or("bad path")?))
    }

    fn read_turns(&self, _path: &str) -> Result<Vec<Turn>, String> { Err("远程主机暂不支持统计".to_string()) }

    fn rename_session(&self, path: &Path, name: &str) -> Result<(), String> {
        if self.is_opencode() {
            let sid = crate::agents::opencode::session_id_of(path.to_str().unwrap_or(""))?;
            let now = crate::util::now_millis();
            self.client.sqlite_exec(opencode_db_expr(self.is_win()), &format!("UPDATE session SET title = {name}, time_updated = {now} WHERE id = {sid}", name = sql_str(name), sid = sql_str(sid)))?;
            return Ok(());
        }
        let pstr = path.to_str().ok_or("invalid path")?;
        let tmp = self.cat_to_temp(pstr)?;
        let src = self.local_source()?;
        src.rename_session(&tmp, name)?;
        let original = self.read_file(pstr).unwrap_or_default();
        let changed = std::fs::read_to_string(&tmp).unwrap_or_default();
        let _ = std::fs::remove_file(&tmp);
        for line in changed.lines().skip(original.lines().count()) {
            if !line.is_empty() {
                self.append_line(pstr, line)?;
            }
        }
        Ok(())
    }

    fn fork_session(&self, _project_key: &str, _source_id: &str, _title: &str) -> Result<String, String> { Err("远程主机暂不支持 fork 会话".to_string()) }
    fn fork_session_before_user_turn(&self, _project_key: &str, _source_id: &str, _title: &str, _keep_user_turns: usize) -> Result<String, String> { Err("远程主机暂不支持 fork 会话".to_string()) }

    fn trash_title(&self, path: &Path) -> String {
        path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }

    fn resume_command(&self, session_id: &str, _path: &str) -> AgentCommand {
        AgentCommand::new("ssh").arg(self.client.target()).arg(session_id)
    }

    fn new_session_command(&self) -> AgentCommand {
        AgentCommand::new("ssh").arg(self.client.target())
    }

    fn chat_slash_commands(&self, _cwd: &str) -> Vec<SlashCommand> { Vec::new() }
    fn image_src(&self, _block: &Value) -> Option<String> { None }

    fn contains_text(&self, path: &str, q_lower: &str) -> bool {
        if self.is_opencode() {
            let Ok(sid) = crate::agents::opencode::session_id_of(path) else { return false; };
            return match self.sqlite(&format!("SELECT EXISTS(SELECT 1 FROM part WHERE session_id = {sid} AND instr(lower(data), {q}) > 0) AS hit", sid = sql_str(sid), q = sql_str(q_lower))) {
                Ok(rows) => rows.first().and_then(|row| row.get("hit").and_then(Value::as_bool)).unwrap_or(false),
                Err(_) => false,
            };
        }
        false
    }

    fn hard_delete_session(&self, path: &Path) -> Result<(), String> {
        if self.is_opencode() {
            let sid = crate::agents::opencode::session_id_of(path.to_str().unwrap_or(""))?;
            self.client.sqlite_exec(opencode_db_expr(self.is_win()), &format!("DELETE FROM session WHERE id = {sid}", sid = sql_str(sid)))?;
            return Ok(());
        }
        let pstr = path.to_str().ok_or("invalid path")?;
        self.remove_file(pstr)?;
        if let Some(parent) = path.parent() {
            self.remove_dir_if_empty(parent.to_str().unwrap_or(""));
        }
        Ok(())
    }

    fn validate_session_path(&self, path: &Path) -> Result<(), String> {
        if self.is_opencode() {
            let _ = crate::agents::opencode::session_id_of(path.to_str().unwrap_or(""))?;
            return Ok(());
        }
        if self.file_exists(path.to_str().ok_or("invalid path")?)? { Ok(()) } else { Err("Session file does not exist".to_string()) }
    }

    fn session_storage_unit(&self, path: &Path) -> Result<SessionStorageUnit, String> {
        self.validate_session_path(path)?;
        Ok(SessionStorageUnit { root_path: path.to_path_buf(), entry_relative_path: PathBuf::new(), kind: SessionStorageKind::File })
    }

    fn validate_restore_target(&self, entry_path: &Path, root_path: &Path, kind: SessionStorageKind) -> Result<(), String> {
        if !entry_path.is_absolute() || !root_path.is_absolute() { return Err("Restore target must be an absolute path".to_string()); }
        if kind != SessionStorageKind::File || entry_path != root_path { return Err("Invalid file-backed session restore target".to_string()); }
        if !crate::util::is_jsonl(entry_path) { return Err("Restore target is not a JSONL file".to_string()); }
        Ok(())
    }

    fn trash_metadata(&self, _unit: &SessionStorageUnit) -> Result<Value, String> { Ok(Value::Null) }
    fn before_soft_delete(&self, _unit: &SessionStorageUnit, _metadata: &Value) -> Result<(), String> { Ok(()) }
    fn after_soft_delete(&self, _unit: &SessionStorageUnit, _metadata: &Value) -> Result<(), String> { Ok(()) }
    fn after_restore(&self, _unit: &SessionStorageUnit, _metadata: &Value) -> Result<(), String> { Ok(()) }

    fn parse_chat_line(&self, line: &str) -> ChatEvent {
        crate::agents::source(&self.agent).map(|s| s.parse_chat_line(line)).unwrap_or(ChatEvent::Ignore)
    }
    fn chat_process_model(&self) -> ChatProcessModel {
        crate::agents::source(&self.agent).map(|s| s.chat_process_model()).unwrap_or(ChatProcessModel::LongLivedStdin)
    }

    fn chat_command(&self, session_id: Option<&str>, permission_mode: &str, model: Option<&str>, effort: Option<&str>, fork: bool) -> Option<AgentCommand> {
        let local = crate::agents::source(&self.agent).ok()?;
        let local_cmd = local.chat_command(session_id, permission_mode, model, effort, fork)?;
        if self.is_win() {
            let ps_cmd = crate::remote::ps_agent_command(&local_cmd);
            let script = format!("[Console]::OutputEncoding=[System.Text.Encoding]::UTF8;{ps_cmd}");
            Some(AgentCommand::new("ssh").arg("-o").arg("BatchMode=yes").arg(self.client.target()).arg(self.client.powershell_argv(&script)))
        } else {
            let remote_cmd = local_cmd.to_posix_shell();
            Some(AgentCommand::new("ssh").arg("-o").arg("BatchMode=yes").arg(self.client.target()).arg(format!("sh -lc {}", crate::remote::posix_quote(&remote_cmd))))
        }
    }

    fn chat_turn_command(&self, session_id: Option<&str>, prompt: &str, permission_mode: &str, model: Option<&str>, effort: Option<&str>) -> Option<AgentCommand> {
        let local = crate::agents::source(&self.agent).ok()?;
        let local_cmd = local.chat_turn_command(session_id, prompt, permission_mode, model, effort)?;
        if self.is_win() {
            let ps_cmd = crate::remote::ps_agent_command(&local_cmd);
            let script = format!("[Console]::OutputEncoding=[System.Text.Encoding]::UTF8;{ps_cmd}");
            Some(AgentCommand::new("ssh").arg("-o").arg("BatchMode=yes").arg(self.client.target()).arg(self.client.powershell_argv(&script)))
        } else {
            let remote_cmd = local_cmd.to_posix_shell();
            Some(AgentCommand::new("ssh").arg("-o").arg("BatchMode=yes").arg(self.client.target()).arg(format!("sh -lc {}", crate::remote::posix_quote(&remote_cmd))))
        }
    }
}