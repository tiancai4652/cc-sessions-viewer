// SSH 纯 shell 命令执行客户端。
//
// 每次调用执行一条 `ssh <target> <shell_cmd>`，用 ControlMaster 复用连接。
// 无需在远端部署任何二进制文件 —— 纯 shell 命令即可。

use std::process::{Command, Stdio};

use super::posix_quote as shell_quote;

/// 一个 SSH 连接，内部用 ControlMaster 自动复用 TCP 连接。
pub struct SshClient {
    target: String,
    control_path: String,
}

impl SshClient {
    /// 预热 ControlMaster 连接。`ssh_target` 可以是 `user@host` 或别名。
    pub fn connect(target: &str, port: Option<u16>) -> Result<Self, String> {
        let control_path = format!("/tmp/cc-sv-ssh-{}-{}", target.replace(['@', ':', '.'], "_"), std::process::id());
        // 预热：建立 ControlMaster 持久连接
        let mut cmd = Command::new("ssh");
        cmd.arg("-o").arg("BatchMode=yes");
        cmd.arg("-o").arg("ConnectTimeout=10");
        cmd.arg("-o").arg(format!("ControlPath={control_path}"));
        cmd.arg("-o").arg("ControlMaster=auto");
        cmd.arg("-o").arg("ControlPersist=600");
        if let Some(p) = port {
            cmd.arg("-p").arg(p.to_string());
        }
        cmd.arg(target);
        cmd.arg("echo").arg("ready");
        cmd.stdin(Stdio::null());
        let status = cmd.status().map_err(|e| format!("SSH 连接失败: {e}"))?;
        if !status.success() {
            return Err("SSH 连接失败，请检查密钥 / ssh config".to_string());
        }
        Ok(Self {
            target: target.to_string(),
            control_path,
        })
    }

    /// 执行一条远程 shell 命令，返回 stdout（UTF-8）。
    /// 命令在远端以 `sh -lc <cmd>` 方式执行，`~` 等 shell 特性正常展开。
    ///
    /// 注意：`sh -lc` 和命令必须作为**单个 argv** 传给 ssh —— ssh 会把所有 argv 用空格
    /// 拼接后再交给远程登录 shell 重新解析，拆成多个参数会丢失命令内的引号 / `$HOME`
    /// 等转义，导致探测、find、sqlite3 全部静默失败（exit 0 但输出为空）。
    pub fn run(&self, shell_cmd: &str) -> Result<String, String> {
        let mut cmd = Command::new("ssh");
        cmd.arg("-o").arg("BatchMode=yes");
        cmd.arg("-o").arg("ConnectTimeout=10");
        cmd.arg("-o").arg(format!("ControlPath={}", self.control_path));
        cmd.arg(&self.target);
        cmd.arg(format!("sh -lc {}", shell_quote(shell_cmd)));
        cmd.stdin(Stdio::null());
        let output = cmd
            .output()
            .map_err(|e| format!("SSH 执行失败: {e}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(stderr.trim().to_string());
        }
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }

    /// 执行一条远程命令，忽略 stdout，只检查成功／失败。
    pub fn run_ok(&self, shell_cmd: &str) -> Result<(), String> {
        self.run(shell_cmd)?;
        Ok(())
    }

    /// 在远程执行 `sqlite3 -json` 查询，返回解析后的行数组（每行一个对象）。
    /// `db_path` 需为远程绝对路径（可含 shell 变量展开，如 `$HOME`）。
    /// SQL 由调用方构造（本模块不注入任何外部参数值，防注入由调用方用引号转义保证）。
    pub fn sqlite(&self, db_path: &str, sql: &str) -> Result<Vec<serde_json::Value>, String> {
        let sql_q = shell_quote(sql);
        let out = self.run(&format!("sqlite3 -json {db_path} {sql_q} 2>/dev/null"))?;
        if out.trim().is_empty() {
            return Ok(Vec::new());
        }
        serde_json::from_str(&out).map_err(|e| format!("远程 sqlite 结果解析失败: {e}"))
    }

    /// 在远程执行一条 sqlite3 写命令（如 UPDATE / DELETE）。
    pub fn sqlite_exec(&self, db_path: &str, sql: &str) -> Result<(), String> {
        let sql_q = shell_quote(sql);
        let db_q = shell_quote(db_path);
        self.run_ok(&format!("sqlite3 {db_q} {sql_q} 2>/dev/null"))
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