# 远程 SSH 会话管理 —— 用户使用指南

> 适用版本：cc-sessions-viewer v0.3.24+
> 功能：像 VS Code Remote-SSH 一样，通过 `ssh user@host` 管理远程服务器上的 agent 会话，
> 体验与本地完全一致。

---

## 一、它能做什么

连接远程主机后，你可以像看本地会话一样：

| 能力 | 说明 |
|------|------|
| 浏览项目 / 会话 | 侧栏按 agent → 项目 → 会话列出远程数据 |
| 阅读会话 | 打开远程会话，消息、工具调用、代码 diff 渲染与本地一致 |
| 搜索 | 跨远程会话搜关键词，命中可跳转打开 |
| Token 用量 | 每个会话的 token 统计 |
| 重命名 / 删除 / 回收站 | 软删到远程回收站、可恢复、可永久删除 |
| 内嵌终端 / Resume | 在窗口里 resume 远程会话，或打开外部终端续聊 |
| GUI 聊天 | 直接跟远程 agent 对话 |
| 实时 tail | 远程会话正在跑时，新消息自动出现 |

## 二、支持哪些 agent

| Agent | 远程存储 | 需要远程装什么 |
|-------|---------|--------------|
| Claude | `~/.claude/projects/` | 无 |
| Codex | `~/.codex/sessions/` | 无 |
| Grok | `$GROK_HOME/sessions/` | 无 |
| Kimi Code / Pi / agy | 各自的 JSONL 目录 | 无 |
| **opencode** | `~/.local/share/opencode/opencode.db` | **需要远程装有 `sqlite3` 命令行** |

> 文件型 agent（Claude/Codex/Grok/Kimi/Pi/agy）远程零依赖；只有 opencode 需要远程
> 预装 `sqlite3`（Linux 一般自带或 `apt install sqlite3`；macOS 自带）。

## 三、开始使用

### 第 1 步：确保本地能 ssh 到远程

先在本机终端确认能免密连通：

```bash
ssh user@your-host    # 或 ssh 别名（~/.ssh/config 里配置的）
```

支持密钥、ssh-agent、`~/.ssh/config` 里的端口/跳板机/ProxyJump 配置——App 完全复用系统的 ssh。

### 第 2 步：添加主机

1. 打开 App，看左侧栏**顶部**（agent 切换条上方）。
2. 点 **「+」** 按钮，弹出「远程主机管理」窗口。
3. 点 **「添加主机」**，填写：
   - **名称**：随便起个显示名（如 `生产机-01`）
   - **分组**：可选，自由字符串（如 `生产环境`），方便归类
   - **SSH 目标**：`user@host` 或 ssh 别名（必填）
   - **端口**：默认 22，可改
4. 点 **「保存」**。

### 第 3 步：连接

在主机列表里点 **「连接」**（或直接点主机行上的连接按钮）。
连接成功后会自动探测远程装了哪些 agent，并显示出来。

> 如果远程开了 opencode 但没装 `sqlite3`，opencode 不会被探测到。请先在远程装好：
> ```bash
> # Debian/Ubuntu
> sudo apt install sqlite3
> # macOS（已自带）
> ```

### 第 4 步：切换主机

连接成功后，侧栏顶部出现主机切换按钮：

- **本机**（Local）— 查看本地会话
- **各远程主机** — 点击即切换到该主机

切换后侧栏、列表、搜索、统计全部针对该主机的数据。

## 四、日常使用

切换主机后，所有操作与本地一致：

- 点项目 → 展开会话列表 → 点会话 → 阅读
- 顶部搜索框 → 搜远程会话内容
- 会话上右键 → 重命名 / 删除到回收站 / 打开位置
- 回收站页 → 列出远程回收站，可恢复 / 永久删除 / 清空
- 会话上点「Resume」→ 窗口内终端或外部终端续聊
- GUI 聊天 → 直接对话
- 打开一个正在跑的会话 → 新消息自动实时出现

## 五、常见问题

### Q1. 连接失败 / 提示 Permission denied
- 先在终端手动 `ssh user@host` 确认能连。
- 检查 `~/.ssh/config` 的别名、密钥文件、端口配置。
- App 只支持密钥/agent 认证（`BatchMode`），**不支持密码交互**——请配好密钥。

### Q2. opencode 没有出现在可用 agent 里
- 远程确认 `~/.local/share/opencode/opencode.db` 存在（跑过 opencode 就有）。
- 远程确认 `sqlite3 --version` 有输出；没有则 `apt install sqlite3`。

### Q3. 远程会话在 App 里看不到新消息
- 实时 tail 是每 2 秒轮询一次的（远程非文件系统事件），最多延迟 2 秒。
- 确认远程 agent 确实在写文件/库（`ls -la` 看 mtime 变化）。

### Q4. 哪些操作远程暂不支持？
- 远程统计页、会话树、原始导出、fork 会话暂不支持。
- opencode 远程回收站暂不支持（其会话是数据库虚拟路径）。

## 六、技术原理（简述）

App 通过 `ssh -o ControlMaster` 长连接复用 TCP 通道，在**远程**执行命令：

- **文件型 agent**：`cat` 远程 JSONL → 传回本地 → 用本地同一套 agent 解析代码渲染。
  结果与本地逐字节一致；远程 CLI 写会话时，下次读取实时反映。
- **opencode**：远程执行与本地相同的 `sqlite3` SQL 查询 → 只把查询结果传回本地解析，
  不拉整个数据库。
- **交互**（Resume / 聊天 / 终端）：本地直接起 `ssh <host> -- <cli>`，命令在**远程**跑，
  天然与 GUI 数据源一致。

## 七、快速排查清单

| 现象 | 检查 |
|------|------|
| 连不上 | `ssh user@host` 本地可通？密钥已配？ |
| 主机列表空 | 已添加主机？名称+SSH 目标填了？ |
| 项目列表空 | 远程该 agent 确实跑过会话？（目录存在吗） |
| opencode 缺失 | 远程装了 `sqlite3` 吗？db 文件在吗？ |
| 搜索无结果 | 换个更短关键词；远程确实有内容？ |
| Resume 打不开 | 远程装了对应 CLI（`claude` / `codex` 等）且命令在 PATH？ |

---

## 八、用 Tailscale 一键连接你自己的设备

如果你在多台设备上装了 **Tailscale** 并登录同一账号，App 可以自动发现设备并
一键连上，不用手动填 IP / 主机名。

**给不懂命令的用户**：直接看小白版教程 `tailscale-quickstart.md`，跟着点
就行（含：怎么开「远程登录」、怎么放钥匙、怎么扫描连接、常见问题）。

下面给**技术用户**的要点：

```bash
# 目标设备（被访问方）一次性前置：
# 1) 装 Tailscale 并登录（同一账号）——设备互通即可，无需装本 App
# 2) 开 SSH 服务：
#    macOS：系统设置 → 通用 → 共享 → 「远程登录」
#    Linux：sudo systemctl enable --now ssh
# 3) 放好你的公钥（在「跑 App 的本机」执行）：
ssh-copy-id 用户名@目标设备名
```

- 目标设备支持 **Linux / macOS / Windows（原生）**。Windows 由 App 自动识别为
  PowerShell 并原生读取（配置步骤见 `device-ai-setup.md` 的 Windows 分支）。
- App 侧：远程主机管理 → **「扫描 Tailscale 设备」** → 每台设备带 SSH 状态徽章
  （SSH 就绪 / 需配置 SSH / 离线）→ 点「添加并连接」。设备名、IP、用户名会
  自动预填（用户名取本机 `whoami`，不同名时编辑主机改一下）。
- App 拿不到目标系统的登录用户名，这是唯一需要手动补的一步（Tailscale 只提供
  设备名和 IP）。
- 技术细节与可行性见 `tailscale-integration.md`。
