// SSH 纯 shell 命令执行客户端。
//
// 每次调用执行一条 `ssh <target> <shell_cmd>`，用 ControlMaster 复用连接。
// 无需在远端部署任何二进制文件 —— 纯 shell 命令即可。
//
// 远端 shell 方言自适应：
//   - POSIX（Linux / macOS / WSL）→ `sh -lc <cmd>`
//   - Windows PowerShell → `powershell -NoProfile -EncodedCommand <base64>`
//     （-EncodedCommand 用 UTF-16LE Base64 完全绕开 cmd/PowerShell 的引号解析层，
//     是 Windows 上最可靠的不换码传参方式）
// 连接时自动探测方言，之后所有命令按方言执行。

use std::process::{Command, Stdio};

use super::{posix_quote as shell_quote, powershell_quote};

/// 远端 shell 方言。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dialect {
    Posix,
    Windows,
}

/// 一个 SSH 连接，内部用 ControlMaster 自动复用 TCP 连接。
pub struct SshClient {
    target: String,
    control_path: String,
    dialect: Dialect,
}

impl SshClient {
    /// 预热 ControlMaster 连接并探测远端 shell 方言。
    /// `ssh_target` 可以是 `user@host` 或别名。
    pub fn connect(target: &str, port: Option<u16>) -> Result<Self, String> {
        let control_path = format!("/tmp/cc-sv-ssh-{}-{}", target.replace(['@', ':', '.'], "_"), std::process::id());
        // 方言探测的第一条命令同时承担预热（建立 ControlMaster），省掉一次往返。
        let dialect = Self::detect_dialect(target, port, &control_path)?;
        Ok(Self {
            target: target.to_string(),
            control_path,
            dialect,
        })
    }

    pub fn dialect(&self) -> Dialect {
        self.dialect
    }

    /// 探测远端 shell 方言：先试 POSIX `sh -lc`（兼作预热），再试 Windows PowerShell。
    fn detect_dialect(target: &str, port: Option<u16>, control_path: &str) -> Result<Dialect, String> {
        // cmd.exe 也有 `echo`，所以用 `sh -lc` 区分：POSIX 有 sh，cmd 没有。
        if let Ok(out) = Self::run_cmd(target, port, control_path, "sh -lc 'echo CC_REMOTE_OK'") {
            if out.contains("CC_REMOTE_OK") {
                return Ok(Dialect::Posix);
            }
        }
        if let Ok(out) = Self::run_cmd(target, port, control_path, "powershell -NoProfile -Command \"echo CC_REMOTE_OK\"") {
            if out.contains("CC_REMOTE_OK") {
                return Ok(Dialect::Windows);
            }
        }
        Err("无法识别远程 shell（POSIX 与 PowerShell 都不通）".to_string())
    }

    /// 执行一条 ssh 命令，`remote_cmd` 作为**单个 argv** 传给 ssh。
    fn run_cmd(
        target: &str,
        port: Option<u16>,
        control_path: &str,
        remote_cmd: &str,
    ) -> Result<String, String> {
        let mut cmd = Command::new("ssh");
        cmd.arg("-o").arg("BatchMode=yes");
        // 首次连接自动记录 host key（accept-new：未知主机才接受，已知的仍严格验证），
        // 否则 BatchMode 下 ssh 无法交互确认、dnsName/IP 首次连接会直接 Host key verification failed。
        cmd.arg("-o").arg("StrictHostKeyChecking=accept-new");
        // 数据通道压缩：会话 JSONL 是大文本，压缩 5-10x，read/list 传输显著提速。
        cmd.arg("-o").arg("Compression=yes");
        cmd.arg("-o").arg("ConnectTimeout=10");
        cmd.arg("-o").arg(format!("ControlPath={control_path}"));
        cmd.arg("-o").arg("ControlMaster=auto");
        cmd.arg("-o").arg("ControlPersist=600");
        if let Some(p) = port {
            cmd.arg("-p").arg(p.to_string());
        }
        cmd.arg(target);
        cmd.arg(remote_cmd);
        cmd.stdin(Stdio::null());
        let output = cmd.output().map_err(|e| format!("SSH 执行失败: {e}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let msg = stderr.trim();
            // PowerShell 命令常用 2>$null 吞掉 stderr，失败时 stderr 可能为空 → 不能回传空串
            //（前端会显示成空白的"失败"）。给一个有意义的兜底。
            return Err(if msg.is_empty() {
                "远程命令执行失败".to_string()
            } else {
                msg.to_string()
            });
        }
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }

    /// 执行一条远程命令，`cmd` 为**当前方言**的命令内容：
    ///   - POSIX：以 `sh -lc <cmd>` 执行（`~` 等 shell 特性正常展开）。
    ///   - Windows：把 `cmd` 当作 PowerShell 脚本，经 `-EncodedCommand` 执行。
    ///
    /// 注意：ssh 会把所有 argv 用空格拼接后再交给远程登录 shell 重新解析，
    /// 所以远程命令必须作为**单个 argv**（含内层引号）传给 ssh，否则会静默失败。
    pub fn run(&self, cmd: &str) -> Result<String, String> {
        let remote_cmd = match self.dialect {
            Dialect::Posix => format!("sh -lc {}", shell_quote(cmd)),
            Dialect::Windows => {
                // 强制 UTF-8 输出，避免 PowerShell 5.1 默认 ANSI 代码页导致中文/UTF-8 内容乱码。
                let script = format!("[Console]::OutputEncoding=[System.Text.Encoding]::UTF8;{cmd}");
                format!("powershell -NoProfile -EncodedCommand {}", Self::ps_encode(&script))
            }
        };
        Self::run_cmd(&self.target, None, &self.control_path, &remote_cmd)
    }

    /// 执行一条远程命令，忽略 stdout，只检查成功／失败。
    pub fn run_ok(&self, shell_cmd: &str) -> Result<(), String> {
        self.run(shell_cmd)?;
        Ok(())
    }

    /// 在远程执行 `sqlite3 -json` 查询，返回解析后的行数组（每行一个对象）。
    /// `db_path` 为远程表达式（POSIX：`$HOME/...`；Windows：`$env:LOCALAPPDATA\...`），
    /// `sql` 为裸 SQL（不含引号包裹）。SQL 在此按当前方言整体加引号：
    ///   单引号包住整个 SQL，SQL 内部的 `'` 字面量（sql_str 产物）会正确还原，
    ///   同时避免裸 SQL 在 sh 里被 `*`/空格拆分、在 PowerShell 里被 `&`/逗号拆参数。
    pub fn sqlite(&self, db_path: &str, sql: &str) -> Result<Vec<serde_json::Value>, String> {
        let cmd = match self.dialect {
            Dialect::Posix => format!("sqlite3 -json {db_path} {} 2>/dev/null", shell_quote(sql)),
            Dialect::Windows => format!("& sqlite3 -json \"{db_path}\" {} 2>$null", powershell_quote(sql)),
        };
        let out = self.run(&cmd)?;
        if out.trim().is_empty() {
            return Err(format!("sqlite3 查询无输出（数据库可能不存在）: {db_path}"));
        }
        serde_json::from_str(&out).map_err(|e| format!("远程 sqlite 结果解析失败: {e}"))
    }

    /// 在远程执行一条 sqlite3 写命令（如 UPDATE / DELETE）。
    pub fn sqlite_exec(&self, db_path: &str, sql: &str) -> Result<(), String> {
        let cmd = match self.dialect {
            Dialect::Posix => format!("sqlite3 {db_path} {} 2>/dev/null", shell_quote(sql)),
            Dialect::Windows => format!("& sqlite3 \"{db_path}\" {} 2>$null", powershell_quote(sql)),
        };
        self.run_ok(&cmd)
    }

    /// PowerShell 脚本 → `-EncodedCommand` 的 Base64（UTF-16LE）。
    fn ps_encode(script: &str) -> String {
        use base64::engine::general_purpose::STANDARD as B64;
        use base64::Engine;
        let utf16le: Vec<u8> = script
            .encode_utf16()
            .flat_map(|c| c.to_le_bytes())
            .collect();
        B64.encode(utf16le)
    }

    /// 生成一条 `powershell -NoProfile -EncodedCommand <base64>` 远程命令 argv
    /// （作为 ssh 的单个参数传入），供 spawn/chat 等场景复用当前方言。
    pub fn powershell_argv(&self, script: &str) -> String {
        format!("powershell -NoProfile -EncodedCommand {}", Self::ps_encode(script))
    }

    pub fn target(&self) -> &str {
        &self.target
    }
}

impl Drop for SshClient {
    fn drop(&mut self) {
        // 关闭 ControlMaster 连接
        let mut cmd = Command::new("ssh");
        cmd.arg("-o").arg(format!("ControlPath={}", self.control_path));
        cmd.arg("-O").arg("exit");
        cmd.arg(&self.target);
        let _ = cmd.status();
    }
}
