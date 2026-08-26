# 通过 Tailscale 跨设备访问 AI 会话与文件 —— 可行性调研

> **不想看原理、只要怎么操作**：请先看小白版 `tailscale-quickstart.md`，
> 不用懂命令，照着点就能连上。本文是技术 / 可行性文档，讲为什么能、平台限制、
> 自动检测的实现。

> 结论先行：**可以。** 本 App 的远程能力是基于系统 `ssh` 的纯 shell 远程执行
> （`SshClient`），而 Tailscale 让所有登入同一账号的设备在一个加密内网里**直接互通**
> （WireGuard 点对点，无需公网端口转发）。把 App 的「SSH 目标」填成另一台设备的
> Tailscale 名称 / IP，就是标准的 `user@host`，现有远程会话浏览、文件浏览、Resume、
> GUI 聊天全部直接可用。**核心功能无需改代码**；App 另加了一个「扫描 Tailscale
> 设备」按钮做一键添加（见第四节），进一步省去手填主机。目标设备只支持
> **Linux / macOS**（Windows 需走 WSL，见第五节）。

---

## 一、为什么开箱即用（本质）

App 的远程架构（见 `remote-ssh-user-guide.md`）本质是：

```
App (macOS) --系统 ssh 命令--> 远程设备（Linux / macOS）
   └ 在远程执行 sh -lc 命令：ls / find / cat / stat / sqlite3
   └ 文件型 agent 走 cat 回传 → 本地同一套解析代码
   └ opencode 走远程 sqlite3 -json → 只回传查询结果
```

而 Tailscale 提供的正是「任何一台设备 = 一个可被直接 ssh 的主机」：

| Tailscale 能力 | 对应到 App 哪里 |
|----------------|----------------|
| 每台设备固定 `100.x.y.z` 地址 | 填进 `SSH 目标` 字段 |
| MagicDNS 名称（`机器名` / `机器名.tailnet名.ts.net`） | 同左，填名称更稳定 |
| 数据面点对点、端到端加密 | 通信安全，不额外配置 |
| 端口 22（或自选端口）可达 | App 的「端口」字段，默认 22 |

App 的 `Host.ssh_target` 字段就是 `user@host` / 别名（见
`src-tauri/src/remote/mod.rs`），`SshClient` 直接 `Command::new("ssh")` 调用
系统 ssh（见 `src-tauri/src/remote/ssh.rs`）。**系统 ssh 能连到的，App 就能连到**，
Tailscale 对 App 完全透明。

> 前提（App 侧约定）：`SshClient` 使用 `BatchMode=yes`，即**只支持密钥 /
> ssh-agent 认证，不支持密码交互**。这点对 Tailscale 没有额外影响 —— 配好密钥即可。

---

## 二、两种接入方式

### 方式 A：Tailscale 组网 + 传统 SSH（推荐）

把 Tailscale 当「免费异地内网 / 免端口转发」用，SSH 认证仍是传统的
`authorized_keys`。最稳，行为与现有 SSH 完全一致。

目标设备（被访问方）需要：

1. 装 Tailscale 并登录同一账号（Windows / macOS / Linux / Android 都行，见下）。
2. 开启 SSH 服务：
   - macOS：系统设置 → 通用 → 共享 → 打开「远程登录」。
   - Linux：`sudo systemctl enable --now ssh`（Debian/Ubuntu）或
     `sudo systemctl enable --now sshd`（RHEL 系）。
3. 把**本机**公钥（`~/.ssh/id_ed25519.pub`）加入目标设备的
   `~/.ssh/authorized_keys`（macOS 用 `ssh-copy-id user@host`）。

### 方式 B：Tailscale SSH（可选，用 Tailnet 身份代替密钥）

Tailscale SSH 拦截目标设备 Tailscale IP 的 22 端口，用**节点身份 + ACL 策略**
认证，不再维护 `authorized_keys`。App 走系统 ssh 同样可以透明工作。

- 目标设备需开启：`sudo tailscale set --ssh`（Linux / 开源版 macOS tailscaled）。
- 客户端需运行 Tailscale 并由其向 ssh-agent 注入临时密钥。
- 由于它替代了「密钥文件」，与本 App 的密钥类排查逻辑不同，遇到问题先回到
  方式 A 验证网络层。

> **建议：先按方式 A 打通，把方式 B 当可选的锦上添花。** 因为 A 不依赖任何
> Tailscale 特定行为，最符合本 App「复用系统 ssh」的设计。

---

## 三、逐步配置（以你的现状为例）

你现在这台机器是 macOS，Tailscale 已登录（你的 tailnet 里已有
`mac-mini`、两台 Windows、一台 Android）。示例是把**另一台设备**加进 App：

1. 在**本机**（跑 App 的机器）确认能免密 ssh 到目标设备：

   ```bash
   ssh user@目标机器名        # MagicDNS 简写
   # 或完整名：ssh user@目标机器名.tailnet名.ts.net
   # 或 IP：  ssh user@100.x.y.z
   ```

   MagicDNS 默认开启；若目标机器名冲突或想用完整名，可用
   `tailscale status` 看每台设备的名称和 `100.x` 地址。

2. 打开 App → 侧栏顶部「+」→ 远程主机管理 → 添加主机：

   | 字段 | 填什么 |
   |------|--------|
   | 名称 | 显示名，如 `远程-Mac` |
   | 分组 | 可选，如 `家里设备` |
   | SSH 目标 | `user@机器名` 或 `user@机器名.tailnet名.ts.net` 或 `user@100.x.y.z` |
   | 端口 | 默认 22；非标端口自己填 |

3. 点「连接」。成功后自动探测远程装了哪些 agent（claude / codex / grok /
   kimicode / pi / agy / opencode），侧栏顶部可切换「本机 / 各远程主机」。

4. 浏览：切换主机后，项目 → 会话 → 阅读 / 搜索 / Token 统计 / 软删恢复、
   文件浏览、Resume / GUI 聊天，全部与本地一致。

### 第 5 步（可选，推荐）：一键扫描 Tailscale 设备

主机管理弹窗里有 **「扫描 Tailscale 设备」** 按钮：

1. 点击后，App 运行本机 `tailscale status --json`，列出 tailnet 里**除本机外**
   的全部设备：设备名、操作系统、在线状态、MagicDNS 名称 / IP。
2. 每台在线设备，App 还会**用本机用户名做一次 ssh 探测**（3 秒超时），并打上
   SSH 状态徽章：
   - **SSH 就绪** = 用户名 + 密钥已就绪，点「添加并连接」即可直接用。
   - **需配置 SSH** = 还没配好，按钮下方给出提示。
   - **离线** = 设备不在线，添加按钮置灰。
3. 点「添加并连接」→ 自动创建主机并连接，SSH 目标预填 `本机用户名@设备名`。

**关于「自动获取用户名」的真相**：Tailscale 只暴露 tailnet 账号（登录邮箱），
**不提供目标设备的本地系统用户名**——这一步在 SSH 层面，App 拿不到。所以采取
「自动验证」策略：预填本机用户名（同名设备零配置），扫描时试一次 ssh，通了标记
「SSH 就绪」，没通明确提示「需配置」，把唯一的待办（放公钥 / 改用户名）明示给用户。

> 实现说明：新增 Tauri 命令 `tailscale_scan`（`src-tauri/src/remote/mod.rs`），
> 直接执行本机 tailscale CLI（优先 macOS 官方 App 内置路径，回退 PATH），
> 对在线设备做 `ssh -o BatchMode=yes -o ConnectTimeout=3 用户名@IP echo ok`
> 探测，复用现有 `host_save` / `host_connect`，无新增远端依赖。

> **目标设备不一定要装本 App**，只要上面有 agent 的会话数据（claude/codex/
> grok/kimi/pi/agy 的 JSONL 目录，或 opencode 的 sqlite 库）就行。headless
> Linux 服务器 / 树莓派同样适用。

---

## 四、设备支持矩阵

| 角色 | 平台 | 是否可用 | 说明 |
|------|------|---------|------|
| 跑 App（客户端） | macOS | ✅ | 本 App 目前只打包 macOS |
| 被访问（目标，需 sshd） | macOS | ✅ | 开「远程登录」即可 |
| 被访问（目标） | Linux | ✅ | 装 openssh-server，POSIX shell 齐全 |
| 被访问（目标） | Windows | ✅ 原生（PowerShell） | App 自动识别 PowerShell，读 Windows 本地会话；见下方 |
| 被访问（目标） | Android / iOS | ❌ | 无 sshd / 无 agent 会话存储 |

### Windows 目标：原生 PowerShell 支持

App 的远程层现在**按远端 shell 方言自动分发**（`ssh.rs` 连接时探测）：
- **POSIX**（Linux / macOS）：走原有 `sh -lc` + `ls`/`find`/`cat`/`stat`。
- **Windows PowerShell**：走 `powershell -NoProfile -EncodedCommand`，用
  `Get-ChildItem` / `Get-Content` / `Get-Item` / `Test-Path` / `Add-Content` /
  `Remove-Item` / `Select-String` 等原生命令，路径用 `$env:USERPROFILE\...`。

所以 Windows 目标**不需要 WSL、不需要搬会话**，直接读 Windows 本地：
- Claude `%USERPROFILE%\.claude\projects\`、Codex `%USERPROFILE%\.codex\sessions\`、
  opencode `%LOCALAPPDATA%\opencode\opencode.db` 等。
- 文件浏览器 / 搜索 / 回收站 / 重命名 / 删除 / Resume / GUI 聊天均已适配。
- 交互 spawn 也走 PowerShell（`Set-Location` + `& 'cli'`）。

> **不想手动敲命令？** 把 `device-ai-setup.md` 的 **Windows 分支（任务 W1~W5）**
> 交给 Windows 上的 AI agent 执行，它会自动装 OpenSSH、放公钥、装 sqlite3 并
> 汇报结果。手动要点：
>
> 1. 装 OpenSSH Server：`Add-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0`
>    然后 `Start-Service sshd` + `Set-Service sshd -StartupType Automatic`。
> 2. 放公钥（Windows 特例）：
>    - 管理员账号 → `C:\ProgramData\ssh\administrators_authorized_keys`，且必须
>      `icacls ... /inheritance:r /grant "Administrators:F" /grant "SYSTEM:F" /grant "NT SERVICE\sshd:F"`
>      （权限不对 sshd 会静默忽略）。
>    - 非管理员账号 → `%USERPROFILE%\.ssh\authorized_keys`。
> 3. opencode 会话需要 `sqlite3.exe`（`winget install SQLite.SQLite` 或官网 zip 放 PATH）。
> 4. App 里 SSH 目标 = `Windows账号名@设备名`（App 扫描预填的是访问方用户名，
>    需在主机「编辑」里改成 Windows 账号名）。

---

## 五、安全性说明

- 传输：Tailscale 用 WireGuard，数据面点对点端到端加密，不经过公网暴露端口。
- 认证：方式 A 仍走你的 SSH 密钥；请只把公钥放上去，私钥留在本机。
- App 只读原始会话内容，删除是移入回收站、不 `rm`；远程行为与本地一致。
- 若目标设备有敏感会话，可用 Tailscale ACL 限制谁、什么端口能访问该设备。

---

## 六、常见问题

### Q1. 连接失败 / Permission denied
- 本机先 `ssh user@机器名` 手动确认通。
- 确认本机公钥已进目标设备 `~/.ssh/authorized_keys`。
- App 用 `BatchMode=yes`，密钥若带口令需先 `ssh-add`（macOS 可
  `ssh-add --apple-use-keychain` 持久化）。
- 两台设备都要在 Tailscale 里且在线（`tailscale status` 看状态，别是 offline）。

### Q2. 目标机器名连不上，但 IP 能连
- MagicDNS 没开，或名称有歧义。用完整名 `机器名.tailnet名.ts.net`，或直接填
  `100.x.y.z` IP。App 对 IP / 名称一视同仁。

### Q3. 远程 opencode 没被探测到
- 目标设备确认 `~/.local/share/opencode/opencode.db` 存在、且装了 `sqlite3`
  （Linux: `sudo apt install sqlite3`）。

### Q4. 远程会话不实时刷新
- 远程 tail 是每 2 秒轮询一次，最多延迟 2 秒，属正常。

### Q5. 想在「没有公网 IP / 都 NAT 后面」的局域网外设备间互访
- Tailscale 正是为此设计的：NAT 穿透打洞，打不通时走 DERP 中继（数据仍加密）。
  无需端口映射、无需公网 IP。这正是本方案的核心价值。

### Q6. 有几台设备都装了 App，能否互相看？
- 可以。每台设备把其它设备当作「远程主机」各自添加即可（被访问方开 sshd +
  公钥）。注意目标须为 Linux/macOS；Windows 目标走 WSL 桥接（见第四节）。

### Q7. 点「扫描 Tailscale 设备」没东西 / 报错
- 本机确认 Tailscale 已安装并登录（`tailscale status` 有输出）。
- 扫描会排除本机；若 tailnet 里只有本机，列表自然是空的。
- App 会依次找 macOS 官方 App 内置 CLI 和 PATH 上的 `tailscale`；两者都没有时
  返回空列表（可 `brew install tailscale` 或装官方 App 后重试）。

### Q8. 显示「需配置 SSH」，怎么才能变成「SSH 就绪」？
- 目标设备放好你的公钥：本机执行 `ssh-copy-id 用户名@设备名`（需先手动 ssh 过
  一次）。再点一次「扫描」。
- 若远端用户名与本机不同：先添加主机（哪怕连不上），点「编辑」改 SSH 目标，
  再点「连接」。App 会把用户名记在主机里，之后扫描 / 连接都直接用。
- 该徽章 = 扫描时用本机用户名做过一次 ssh 探测，只表示「预填的用户名能否免密
  连通」，不代表设备上一定有 agent 会话。

---

## 七、总结

| 问题 | 结论 |
|------|------|
| 能不能跨设备看 AI 会话 / 文件？ | ✅ 能 |
| 需要改代码吗？ | 核心能力不需要；「扫描 Tailscale 设备」已内置（新增 `tailscale_scan` 命令） |
| 需要每个目标设备装 App 吗？ | ❌ 不需要，只需 sshd + 会话数据 |
| 目标设备平台限制？ | Linux / macOS；Windows 需走 WSL 桥接 |
| 主要步骤 | ① 目标设备开 sshd + 放公钥 ② App 扫描 Tailscale 设备 → 添加并连接（或手填名称/IP）③ 浏览 |
