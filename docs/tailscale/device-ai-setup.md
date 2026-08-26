# 设备接入任务书（给设备上运行的 AI agent 执行）

> **角色**：你运行在一台设备上，这台设备将作为"被访问方"，被另一台电脑上的
> cc-sessions-viewer App 通过 SSH 访问，用来浏览本机的 AI 会话（Claude / Codex /
> Grok / opencode 等）和文件。
> **你的任务**：先按【任务 0】判断系统，然后走对应分支——macOS / Linux 走
> 任务 1~5，Windows 走任务 W1~W5。每步都验证，做完把结果汇报给用户。
> **原则**：任何一步失败就停下来，说明错误和已完成步骤，不要盲目重试、不要
> 自行扩大改动范围。

---

## 任务 0：先判断系统

运行 `uname -s`：

- 输出 `Darwin` → 本机是 macOS，走【macOS / Linux 分支】（任务 1~5）
- 输出 `Linux` → 再运行 `grep -qi microsoft /proc/version && echo wsl`：
  - 输出了 `wsl` → 本机是 **Windows 上的 WSL**（Windows 作为被访问方）→ 走
    【Windows 分支】（任务 W1~W5），你是在 WSL 里跑的，Windows 侧命令请用
    `powershell.exe -NoProfile -Command '<命令>'` 执行，或让用户开管理员 PowerShell
  - 无输出 → 本机是纯 Linux → 走【macOS / Linux 分支】（任务 1~5）
- 输出含 `MINGW` / `MSYS` / `CYGWIN`，或在 PowerShell 里看到 `$env:OS` 是
  `Windows_NT` → 本机是原生 Windows → 走【Windows 分支】（任务 W1~W5）

> Windows 作为被访问方**必须支持**，走 WSL 桥接：App 通过 ssh 进到 Windows 的
> OpenSSH Server，落地到 WSL 的 bash——这样 App 的所有 POSIX 命令照常工作。
> **硬前提：agent 要在 WSL 里跑**（Windows 上 Claude Code / Codex 的常规做法）。
> 若 agent 是在原生 Windows（cmd/PowerShell）里跑的，本方案看不到那些会话。

---

## 任务 1：开启 SSH 远程登录

【macOS 分支】
```bash
sudo systemsetup -setremotelogin on
```
验证：`sudo systemsetup -getremotelogin` 输出为 `Remote Login: On`。

【Linux 分支】
```bash
# Debian / Ubuntu：
sudo apt-get update && sudo apt-get install -y openssh-server
sudo systemctl enable --now ssh
# RHEL / Fedora / CentOS：
# sudo dnf install -y openssh-server && sudo systemctl enable --now sshd
```
验证：`systemctl is-active ssh 2>/dev/null || systemctl is-active sshd` 输出 `active`。

> 不要修改 sshd 的端口 / 其它配置。App 默认用 22 端口。

---

## 任务 2：放好"访问方电脑"的公钥（最关键）

App 靠密钥免密连接，目标设备的 `authorized_keys` 里必须有**访问方电脑**的公钥。

1. 先看本机（目标设备）已有公钥：`ls ~/.ssh/*.pub 2>/dev/null`。这些**不是**要
   用的，不要拿它们当访问方公钥。
2. 向用户索要**访问方电脑**（跑 cc-sessions-viewer 的那台）的公钥，形如：
   `ssh-ed25519 AAAA... 用户名@主机名`。
   - 用户不知道怎么拿 → 请用户去访问方电脑终端运行下面命令，把输出复制回来：
     ```bash
     cat ~/.ssh/id_ed25519.pub
     # 若报"没有这个文件"，先运行：ssh-keygen -t ed25519 -N '' -f ~/.ssh/id_ed25519
     # 再运行 cat 复制
     ```
3. 把拿到的公钥追加进本机 authorized_keys：
   ```bash
   mkdir -p ~/.ssh && chmod 700 ~/.ssh
   echo 'PASTE_THE_ACCESSOR_PUBLIC_KEY_HERE' >> ~/.ssh/authorized_keys
   chmod 600 ~/.ssh/authorized_keys
   ```
   注意：一个条目一行；先检查是否已存在同一行公钥，避免重复。
4. 验证：`grep -c '^ssh-' ~/.ssh/authorized_keys` 输出的数字 ≥ 1。

> 若用户希望**完全不用密钥**：可改用 Tailscale 自带的 SSH——在 Linux（或从官网
> 装的开源版 macOS Tailscale）上执行 `sudo tailscale set --ssh`。这样跳过本任务
> 第 2~4 步。默认仍按上方密钥方式做，最稳。

---

## 任务 3：安装 App 依赖（sqlite3）

- 检查：`sqlite3 --version`
- macOS 自带，一般无需安装；Linux 没有则：
  ```bash
  sudo apt-get install -y sqlite3   # 或按发行版：sudo dnf install -y sqlite
  ```
- 验证：`sqlite3 --version` 有输出。

> 只有 opencode 会话需要 sqlite3；其它 agent（Claude/Codex/Grok/Kimi/Pi/agy）
> 是文件型，不依赖它。但还是装上，省得 App 探测不到 opencode。

---

## 任务 4：确认各 agent 的会话数据在预期位置

这些路径存在 = 该 agent 会出现在 App 里。逐个检查并记录存在哪些：

| agent | 路径 |
|-------|------|
| Claude | `~/.claude/projects/` |
| Codex | `~/.codex/sessions/` |
| Grok | `~/.grok/sessions/`（若设了 `$GROK_HOME` 则用它） |
| opencode | `~/.local/share/opencode/opencode.db` |
| Kimi | `~/.kimicode/projects/` |
| Pi | `~/.pi/sessions/` |
| agy | `~/.gemini/antigravity-cli/brain/` |

验证示例：
```bash
ls -d ~/.claude/projects/*/ 2>/dev/null | head -1   # Claude 有会话则输出非空
test -f ~/.local/share/opencode/opencode.db && echo "opencode db OK"
```

> 这些是**只读数据**，不要修改、删除、移动任何会话文件。App 删除操作是移入
> 回收站，不会影响原始内容，但你无需在这里做任何清理。

---

## 任务 5（macOS / Linux 分支）：汇报给用户（App 里怎么填）

把下面这些结果明确汇报给用户：

1. **系统**：`uname` 输出（必须是 Darwin 或 Linux）。
2. **SSH 目标**：`<用户名>@<设备名>`
   - 用户名 = `whoami` 的输出
   - 设备名 = Tailscale 里这台设备的名字或 IP。运行 `tailscale status`（本机那行
     `100.x.y.z` 地址或 `机器名.tailnet.ts.net`）；没有 tailscale 就填本机 IP
     （`ipconfig getifaddr en0`，macOS）或 `hostname -I`（Linux）。
3. **已确认存在的 agent**：任务 4 里存在哪些，列出来。
4. **用户接下来在 App 里**：远程主机管理 →「扫描 Tailscale 设备」→ 找到这台
   设备 → 应显示 **SSH 就绪** → 点「添加并连接」。
   - 若显示「需配置 SSH」：最常见是任务 2 公钥没放对；其次是用户名与访问方
     电脑的本机用户名不同——在 App 主机列表里「编辑」SSH 目标，把用户名改成
     本机 `whoami` 的结果即可。

---

## Windows 分支（任务 W1 ~ W5）

> **只给 Windows 设备用**：直接复制 `windows-device-ai-setup.md` 给 Windows 上的
> AI 执行即可（自包含，无需读本文件）。下面内容与之一致，保留在此便于统一维护。

> 适用：目标设备是 Windows（原生，无需 WSL）。
> App 已原生支持 Windows 目标：ssh 进去后自动识别为 PowerShell，用
> `Get-ChildItem` / `Get-Content` 等原生命令读取 **Windows 本地的 agent 会话**
> （`C:\Users\<用户>\.claude`、`C:\Users\<用户>\.codex` 等），**不需要装 WSL、
> 不需要搬任何会话**。

### W1. 安装并启动 Windows OpenSSH Server（需管理员 PowerShell）

```powershell
Add-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0
Start-Service sshd
Set-Service -Name sshd -StartupType Automatic
```
若上面装法不可用（老版本 / 无外网），备选：`winget install Microsoft.OpenSSH.Beta`。
防火墙放行 22 端口（一般装好自动建了，没有就手动）：
```powershell
New-NetFirewallRule -Name sshd -DisplayName 'OpenSSH Server (sshd)' -Enabled True -Direction Inbound -Protocol TCP -Action Allow -LocalPort 22
```
验证：`Get-Service sshd | Select-Object Status` 输出 `Running`。

> 如果从 WSL / Git Bash 里操作：上面的命令用
> `powershell.exe -NoProfile -Command "<上面的命令>"` 执行；需要管理员权限时，
> 请用户右键「以管理员身份运行 PowerShell」后粘贴执行。

### W2. 放好"访问方电脑"的公钥（Windows 有特殊规矩，最容易踩坑）

App 靠密钥免密连接，目标设备的 `authorized_keys` 里必须有**访问方电脑**的公钥。

1. 先向用户索要**访问方电脑**（跑 cc-sessions-viewer 的那台）的公钥，形如
   `ssh-ed25519 AAAA... 用户名@主机名`（用户不知道就请他在那台电脑跑
   `cat ~/.ssh/id_ed25519.pub` 复制回来；没有则先
   `ssh-keygen -t ed25519 -N '' -f ~/.ssh/id_ed25519`）。
2. 判断 ssh 登录用户名会是谁：就是 **Windows 账号名**（不是别的）。
   在 PowerShell 运行 `whoami`，取 `\` 后面的部分（如 `DESKTOP-ABC\zhangran`
   里的 `zhangran`）。
3. 判断这个 Windows 账号是否在管理员组：
   ```powershell
   net localgroup Administrators
   ```
   看列表里有没有你的 Windows 用户名。

4. **如果该账号是管理员** → 公钥必须写到
   `C:\ProgramData\ssh\administrators_authorized_keys`，且**必须收紧权限**
   （否则 sshd 静默忽略、连不上）。在管理员 PowerShell 里：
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

6. 验证（任选其一）：
   ```powershell
   Get-Content "C:\ProgramData\ssh\administrators_authorized_keys"   # 管理员路径
   Get-Content "$env:USERPROFILE\.ssh\authorized_keys"               # 非管理员路径
   ```
   能看到那行公钥即可。

### W3. 装 App 依赖：sqlite3（opencode 会话需要）

```powershell
# 有 winget 直接装：
winget install SQLite.SQLite
# 或去 https://www.sqlite.org/download.html 下 sqlite-tools-win-x64 zip，
# 把 sqlite3.exe 放进 PATH（如 C:\Windows 或 C:\Tools）。
```
验证：`sqlite3 --version` 有输出（可能要新开一个终端让 PATH 生效）。

> 只有 opencode 会话需要 sqlite3；Claude / Codex / Grok 等文件型 agent 不需要。

### W4. 确认各 agent 的会话数据在预期位置

这些路径存在 = 该 agent 会出现在 App 里。逐个检查并记录存在哪些：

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

### W5. 汇报给用户（App 里怎么填）

1. **系统**：Windows（App 会自动识别为 PowerShell，无需用户选择）。
2. **SSH 目标**：`<Windows账号名>@<设备名>`
   - 用户名是 **Windows 账号名**（W2 第 2 步的 `whoami` 结果）。
   - 设备名 = Tailscale 里这台 Windows 的名字或 `100.x.y.z`（`tailscale status`
     查看）。
3. **已确认存在的 agent**：W4 里记录的有哪些。
4. **用户接下来在 App 里**：远程主机管理 →「扫描 Tailscale 设备」→ 找到这台
   Windows。
   - 这台设备显示 **「需配置 SSH」是正常的**：App 预填的是访问方电脑的用户名，
     与 Windows 账号名不同。在主机列表里点「编辑」，把 SSH 目标改成
     `<Windows账号名>@<设备名>`，再点「连接」。
   - 连接成功后，App 自动用 PowerShell 读取本机会话，**不需要 WSL、不需要搬文件**。

### W 分支收尾验证（全部打勾才算完成）

- [ ] `Get-Service sshd` 为 Running
- [ ] 公钥已写入正确位置（管理员→ProgramData；非管理员→用户 .ssh）
- [ ] `sqlite3 --version` 有输出（或确认这台机器没有 opencode 会话）
- [ ] 已确认本机有哪些 agent 会话（W4）
- [ ] 已把「SSH 目标 = Windows账号名@设备名」汇报给用户

---

## 收尾检查单（全部打勾才算完成）

**macOS / Linux 分支**
- [ ] `uname` 是 Darwin 或 Linux（Linux 且 `/proc/version` 无 microsoft）
- [ ] ssh 服务 active（任务 1 验证通过）
- [ ] `~/.ssh/authorized_keys` 里 ≥1 条公钥（或已改用 Tailscale SSH）
- [ ] `sqlite3 --version` 有输出
- [ ] 已记录本机有哪些 agent 会话
- [ ] 已把「SSH 目标 = 用户名@设备名」汇报给用户

**Windows 分支**（按上面 W1~W5 的要求逐项核对）
