# Windows 设备接入需求文档（给运行在 Windows 上的 AI agent）

> **你是执行者**：你运行在一台 **Windows** 设备上（可以是原生 cmd/PowerShell，
> 也可以是 WSL 里）。这台设备将被另一台电脑上的 **cc-sessions-viewer** App 通过
> SSH 访问，用来浏览**本机 Windows 上已有的 AI 会话**（Claude / Codex / Grok /
> opencode 等，存放在 `C:\Users\你的用户名\` 下的 `.claude` / `.codex` 等目录）。
>
> **目标**：按顺序完成下面 5 组任务，每步验证。做完后按【W5】把结果汇报给用户。
> **不需要装 WSL，不需要搬动任何会话文件。**
> **原则**：任何一步失败就停下来，说明错误和已完成步骤，不要盲目重试、不要
> 自行扩大改动范围。

---

## 第 0 步（访问方电脑侧，本文件执行前）：准备公钥

App 靠密钥免密连接，**访问方电脑**（跑 cc-sessions-viewer 的那台，通常是你的一台
Mac）必须先有一对 SSH 密钥，并把**公钥**提供给你（用于 W2）。

在访问方电脑的终端确认 / 生成：

```bash
ls ~/.ssh/*.pub        # 已有公钥 → 看下面的 cat
ssh-keygen -t ed25519 -N '' -f ~/.ssh/id_ed25519   # 没有则先生成
cat ~/.ssh/id_ed25519.pub
```

把 `cat` 输出的那行（形如 `ssh-ed25519 AAAA... 用户名@主机名`）交给执行本文件的
Windows AI，供 W2 使用。

---

## W1. 安装并启动 Windows OpenSSH Server（需管理员 PowerShell）

在**管理员权限**的 PowerShell 里执行：

```powershell
Add-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0
Start-Service sshd
Set-Service -Name sshd -StartupType Automatic
```

- 上面装法不可用（老系统 / 无外网）→ 备选：`winget install Microsoft.OpenSSH.Beta`
- 防火墙放行 22 端口（一般装好自动建了，没有就手动）：
  ```powershell
  New-NetFirewallRule -Name sshd -DisplayName 'OpenSSH Server (sshd)' -Enabled True -Direction Inbound -Protocol TCP -Action Allow -LocalPort 22
  ```

验证：`Get-Service sshd | Select-Object Status` 输出 `Running`。

> 如果你是从 WSL / Git Bash 里操作：用
> `powershell.exe -NoProfile -Command "<上面的命令>"` 执行；需要管理员权限时，
> 请用户右键「以管理员身份运行 PowerShell」粘贴执行。

---

## W2. 放好"访问方电脑"的公钥（最关键，Windows 有特殊规矩）

App 靠密钥免密连接，本机的 `authorized_keys` 里必须有**访问方电脑**的公钥。

1. 向用户索要**访问方电脑**（跑 cc-sessions-viewer 的那台）的公钥，形如
   `ssh-ed25519 AAAA... 用户名@主机名`。
   - 访问方电脑侧的准备见上面【第 0 步】；用户不知道怎么拿 → 请他运行
     `cat ~/.ssh/id_ed25519.pub` 并复制结果给你。
2. 确定 ssh 登录用户名 = **Windows 账号名**：PowerShell 运行 `whoami`，
   取 `\` 后面的部分（如 `DESKTOP-ABC\zhangran` 里的 `zhangran`）。
3. 判断这个 Windows 账号是否在管理员组：
   ```powershell
   net localgroup Administrators
   ```
   看列表里有没有你的 Windows 用户名。

4. **如果该账号是管理员** → 公钥写到 `C:\ProgramData\ssh\administrators_authorized_keys`，
   **必须收紧权限**（否则 sshd 静默忽略、连不上）。管理员 PowerShell：
   ```powershell
   $f = "C:\ProgramData\ssh\administrators_authorized_keys"
   Add-Content -Path $f -Value "PASTE_THE_ACCESSOR_PUBLIC_KEY_HERE"
   icacls $f /inheritance:r /grant "Administrators:F" /grant "SYSTEM:F" /grant "NT SERVICE\sshd:F"
   ```

5. **如果该账号不是管理员** → 公钥写到该用户的 `.ssh` 目录：
   ```powershell
   $f = "$env:USERPROFILE\.ssh\authorized_keys"
   New-Item -ItemType Directory -Force -Path "$env:USERPROFILE\.ssh" | Out-Null
   Add-Content -Path $f -Value "PASTE_THE_ACCESSOR_PUBLIC_KEY_HERE"
   ```

6. 验证：`Get-Content` 上面那个文件，能看到那行公钥即可。

---

## W3. 装 App 依赖：sqlite3（opencode 会话需要）

```powershell
winget install SQLite.SQLite
# 装完可能要新开一个终端让 PATH 生效
```
验证：`sqlite3 --version` 有输出。

> 只有 opencode 会话需要 sqlite3；Claude / Codex / Grok / Kimi / Pi 是文件型，
> 不需要。本机没装 opencode 就跳过也行，但装上更稳。

---

## W4. 确认各 agent 的会话数据在预期位置

存在 = 该 agent 会出现在 App 里。逐个检查并记录：

| agent | 路径 |
|-------|------|
| Claude | `%USERPROFILE%\.claude\projects\` |
| Codex | `%USERPROFILE%\.codex\sessions\` |
| Grok | `%USERPROFILE%\.grok\sessions\` |
| opencode | `%LOCALAPPDATA%\opencode\opencode.db` |
| Kimi | `%USERPROFILE%\.kimicode\projects\` |
| Pi | `%USERPROFILE%\.pi\sessions\` |

验证示例：
```powershell
Test-Path "$env:USERPROFILE\.claude\projects"
Test-Path "$env:LOCALAPPDATA\opencode\opencode.db"
```

> 这些是**只读数据**，不要修改、删除、移动任何会话文件。

---

## W5. 汇报给用户（App 里怎么填）

把下面结果明确汇报给用户：

1. **系统**：Windows（App 会自动识别为 PowerShell，无需用户选择）。
2. **SSH 目标**：`<Windows账号名>@<设备名>`
   - 用户名 = W2 第 2 步 `whoami` 的结果（Windows 账号名）。
   - 设备名 = Tailscale 里这台设备的名字或 `100.x.y.z`（`tailscale status` 查看；
     没装 Tailscale 就用 `hostname` 或内网 IP）。
3. **已确认存在的 agent**：W4 里有哪些。
4. **用户接下来在 App 里**：远程主机管理 →「扫描 Tailscale 设备」→ 找到这台
   Windows → 点「编辑」把 SSH 目标改成 `<Windows账号名>@<设备名>`（App 扫描
   预填的是访问方电脑的用户名，与 Windows 账号名不同，需改）→「连接」。

---

## 收尾检查单（全部打勾才算完成）

- [ ] `Get-Service sshd` 为 `Running`
- [ ] 公钥已写入正确位置（管理员→ProgramData；非管理员→用户 .ssh）
- [ ] `sqlite3 --version` 有输出（或确认本机没有 opencode 会话）
- [ ] 已确认本机有哪些 agent 会话（W4）
- [ ] 已把「SSH 目标 = Windows账号名@设备名」汇报给用户
