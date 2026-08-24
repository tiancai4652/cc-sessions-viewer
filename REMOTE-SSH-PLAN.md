# 远程主机 SSH 会话管理 —— 方案评估与设计

> 目标：让 cc-sessions-viewer 像 VS Code Remote-SSH 一样，能 SSH 连到远程主机，
> 用**现有的会话管理能力**（浏览、搜索、token 统计、导出、回收站、resume 等）管控
> 远程主机上的 agent 会话，并在侧边栏按「主机分组」组织多台主机。

---

## 一、现状评估（可行性判断）

### 1.1 结论先行

**可行，且改动可控。** 这个项目最关键的架构红利是：

- 后端把所有 agent 的会话存储抽象成了**一个 `SessionSource` trait**
  （`src-tauri/src/agents/mod.rs`），`lib.rs` 里的命令全部走
  `agents::source(&agent)?.<method>()` 分发，前端只认 `agent` 字符串。
- 前端 `Agent` 是字符串联合类型（`types.ts`），`ChatView` / 会话列表 / 搜索跳转等
  全部是「agent + path」驱动的，不感知数据是本地还是远程。

只要让「远程主机的会话」也能被一个 `SessionSource` 实现覆盖，**前端几乎零改动**就能复用
现有浏览 / 聊天回放 / 搜索 / 统计 / 导出能力。

### 1.2 核心障碍（当前为何管不了服务器会话）

| # | 障碍 | 位置 | 说明 |
|---|------|------|------|
| 1 | 所有 I/O 都假设本地文件系统 | `agents/*.rs`、`util::home()` | 目录、`~/.<agent>`、JSONL 路径全是本地绝对路径 |
| 2 | 解析逻辑绑定本地文件 | `read_session` / `list_sessions` | 需要能在远程执行同一套 parser |
| 3 | 实时 tail 用本地 fs watcher | `watch.rs` | notify 只能盯本地文件 |
| 4 | resume / GUI chat 是本地 spawn 子进程 | `pty.rs` / `agent_chat.rs` | 远程要改成「经 SSH 跑远程 CLI」 |
| 5 | 回收站落在本地 | `trash.rs` | `~/.claude/.session-viewer-trash` 是本地目录 |
| 6 | 命令签名没有「主机」维度 | `lib.rs` 全部命令 | 需要一个 host 路由层 |

### 1.3 关键设计取向

**用「远程 RPC 复用同一套 Rust 解析代码」，而不是「把文件拉到本地再解析」。**

原因：
- 直接 `scp`/SFTP 拉文件会重复实现 `list_sessions` 的深解析、usage 聚合、搜索等逻辑，且带宽/延迟不可控；
- 本项目后端就是 Rust，天然可以编出一个**无头 helper 二进制**，在远程跑同一 crate 里的
  `agents::source(agent)` + 共享自由函数（`search` / `session_usage` / `agent_stats`），
  **解析逻辑零重复**；
- SSH 进程的 stdin/stdout 就是一个现成的、加密的 JSON-RPC 通道，不需要额外开端口 / 反向隧道。

**SSH 用系统 `ssh` 客户端，而不是纯 Rust 库（russh）。**
理由：自动继承用户 `~/.ssh/config`（别名、端口、跳板机、ProxyJump）、ssh-agent、密钥文件，
不需要在 App 里再管密钥/known_hosts，行为与用户命令行 ssh 完全一致。VSCode Remote 也是这个思路。

---

## 二、总体架构

```
┌──────────────────────────── 本机 (Tauri App) ────────────────────────────┐
│  Vue3 前端                                                              │
│    Sidebar（主机分组 → agent → 项目）  ChatView  搜索  统计  回收站      │
│        │ invoke(agent, path, hostId, ...)                                │
│  Rust 后端                                                              │
│    RemoteHub（已连接主机注册表，currentHost 路由）                        │
│    ┌─ agents::source(agent)              ← 本机（现状，不变）            │
│    └─ remote::HostSource : SessionSource ← 远程（新，每主机一个实例）     │
│          │ 经 SSH 长连接跑 line-JSON RPC                                  │
└──────────────┬───────────────────────────────────────────────────────────┘
               │ ssh -o BatchMode <host> cc-sv-remote        （长驻进程）
┌──────────────▼─────────────────────────────────────────── 远程主机 ───────┐
│  cc-sv-remote 二进制（由同一个 src-tauri crate 编出的无头模式）            │
│    stdin 逐行读 {"method":"list_sessions","args":{...}}                   │
│    agents::source(agent).list_sessions(...) / search(...) / trash 操作    │
│    stdout 逐行回 {"ok":true,"data":...} 或 {"ok":false,"error":...}       │
└───────────────────────────────────────────────────────────────────────────┘
```

### 2.1 主机（Host）模型

```jsonc
// 持久化：app 数据目录下 hosts.json
{
  "hosts": [
    {
      "id": "prod-01",
      "name": "生产机-01",
      "group": "生产环境",            // ← 主机分组
      "sshTarget": "root@10.0.0.5",   // 支持 ssh 别名 / user@host / host
      "port": 22,
      "helperPath": "~/.local/bin/cc-sv-remote",  // 可自动部署后的路径
      "agentCache": ["claude", "opencode"],       // 探测到的远程可用 agent
      "lastSeen": 0
    }
  ]
}
```

- **凭据策略**：App 不存密码，一律走系统 ssh（密钥 / agent / config）。
- **主机分组**：`group` 字段自由字符串；前端按 group 折叠展示（类似 worktree 的
  `parentDirName` 折叠交互，`Sidebar.vue` 已有成熟先例）。

### 2.2 RPC 协议（SSH stdin/stdout，逐行 JSON）

| method | 后端复用 | 说明 |
|--------|----------|------|
| `list_projects` / `list_sessions` / `read_session` / `read_session_at` / `session_tree` / `session_export_json` | `SessionSource` 各方法 | 直接复用 trait |
| `usage_summary` / `context_usage` / `last_prompt` | 同上 + `session_usage()` | |
| `search` | `agents::search()` | 远程机上用其 CPU 并行扫，只回命中 |
| `agent_stats` / `start_agent_stats` | `agents::agent_stats()` / `stats::stream` | 统计远程 |
| `rename` / `fork` / `hard_delete` | `SessionSource` | 写操作落远程盘 |
| `list_trash` / `restore` / `permanent_delete` / `empty_trash` | `trash.rs` | helper 内 `util::home()` = 远程 HOME，回收站自然落在远程 |
| `codex_archive` | `lib.rs` 现有逻辑 | 远程调 `codex archive` |
| `watch_poll` | 轮询 tail | 见 §4.3 |
| `ping` / `version` | — | 连通性 + helper 版本校验 |

协议安全：helper 复用本地同样的路径校验（`validate_session_path`、`[A-Za-z0-9-]+` id 白名单），
不新增攻击面；行协议天然防粘包。

---

## 三、落地步骤（分阶段）

### Phase 0 — 概念验证（Spike，0.5 天）

1. 在 crate 里加一个 bin target `cc-sv-remote`（headless，不引 Tauri），
   main 循环 = 逐行读 stdin → match method → 调 `agents::source` + 共享自由函数 → 逐行回 JSON。
2. 本机验证：`echo '{"method":"list_projects","args":{"agent":"claude"}}' | cargo run --bin cc-sv-remote`。
3. 跨机验证：`scp` 到一台 Linux 上 `chmod +x`，`ssh host cc-sv-remote` 跑通 `ping` + `list_projects`。

**验收**：同一套解析代码在远程能列项目、列会话。

### Phase 1 — 主机管理 + 只读浏览（2-3 天）

**后端**
- `remote/mod.rs`：`Host` 结构 + `hosts.json` 读写（增删改查、分组字段）。
- `remote/ssh.rs`：spawn 长驻 `ssh <host> <helperPath>` 进程，维护写锁与请求/响应配对；
  复用 `runtime.rs` 的子进程治理（退出时清理）。
- `remote/host_source.rs`：实现 `SessionSource`（list/read/usage/search 等），每方法 = 一次 RPC。
- `lib.rs`：新增 `RemoteHub`（`Mutex<HashMap<hostId, HostSource>>`）+ 命令
  `host_connect` / `host_disconnect` / `host_list` / `host_add` / `host_remove` /
  `host_set_active`。**连接后** `agents::source` 改造为 `resolve_source(hostId, agent)`：
  无 host 时 = 本地（现状），有 host 时 = `HostSource`。

**前端**
- 主机管理弹窗：增删改主机、填 `name/group/sshTarget`、测试连接、显示远程可用 agent。
- Sidebar 顶部加主机切换条（Local / 各主机），主机按 `group` 折叠分组展示。
- 选定主机后走原 `list_projects/list_sessions/read_session`，ChatView 复用（零改动）。

**验收**：能连上远程主机，按主机分组看到多台机器，浏览 / 回放远程 claude + opencode 会话。

### Phase 2 — 会话管理（读写，2 天）

- `rename` / `fork` / `hard_delete` / `soft_delete` → RPC，回收站落远程
  （`list_trash` / `restore` / `empty` 也走 RPC）。
- 删除 / 重命名后前端刷新会话列表（现有刷新逻辑复用）。
- 每个主机独立回收站；跨主机不做共享（避免混淆）。

**验收**：远程会话可重命名、可软删 / 还原、可永久删除，行为与本地一致。

### Phase 3 — 实时 + 续聊 + 统计（3-4 天）

- **实时 tail（§4.3）**：`watch.rs` 增加远程分支 —— 周期性 RPC `watch_poll(path, offset)`，
  每次返回新增行字节，本地增量解析；关闭连接即停。
- **Resume / New session（§4.4）**：`pty_spawn*` / `resume_session` 的远程分支 =
  `ssh <host> -- <shell -l -c "cd <cwd> && <resume CLI>"`，本地 xterm.js 只管渲染。
- **GUI chat**：远程分支 = 通过 SSH 长连接跑 `chat_command`，`agent_chat.rs` 的事件归一
  （`parse_chat_line`）本就纯文本行处理，**无需改动**，只把子进程换成 SSH 进程。
- **统计**：`agent_stats` / `start_agent_stats` 远程分支，进度事件照常推送。

**验收**：远程会话可实时看到新消息、可在内嵌终端里 resume / 新开会话、统计页能出远程数据。

### Phase 4 — 打磨（按需）

- **helper 自动部署**：连接时 `which cc-sv-remote` 探测 → 缺失/版本旧则 scp 上传并
  `chmod +x`（参考 VSCode Remote 的 server 自动安装）。
- **多 agent 自动探测**：helper `ping` 返回可用的 agent 集合（逐个 `source()` try），
  前端按主机显示可用 agent。
- **Windows 客户端**：要求系统 OpenSSH 客户端（Win10+ 内置）；注意 PowerShell 与 POSIX
  shell 的分歧（项目 CLAUDE.md 已有明确 INVARIANTS）。
- **代理 / 跳板**：依赖 `~/.ssh/config` 的 `ProxyJump`，天然支持。
- **性能**：超大会话读取出结果缓存（按 `(host, path, remote_mtime)` 缓存，仿 `USAGE_CACHE`）；
  多主机并行搜索时每主机独立连接。

---

## 四、关键实现细节

### 4.1 helper 与主程序共享代码

新增 `src-tauri/src/bin/cc-sv-remote.rs`，`use cc_sessions_viewer_lib::agents;`。
需要把 `agents`、`trash`、`stats`、`util` 模块从 lib crate 暴露出来
（当前 `agents`/`stats` 已 `pub`，`trash`/`util` 需放开）。`#[tauri::command]` 不能复用在
bin 里 —— 但那些命令体都是对 trait / 自由函数的薄封装，直接在 helper 里写 match 即可。

### 4.2 SSH 进程治理

- 每主机一个长驻 `ssh` 子进程；退出 App（`cleanup_runtime_children`）一并杀掉。
- 用 `Command` 启动：`ssh -o BatchMode=yes -o ConnectTimeout=10 <target> <helperPath>`
  （`BatchMode` 避免卡在密码交互；纯 key 认证）。
- 单连接串行化请求即可（list/read 都是突发式）；Phase 4 如需并行再加连接池。

### 4.3 远程实时 tail（轮询方案）

- 不用远程 inotify（跨机文件系统事件不可靠且复杂），用**轮询**：
  前端开启 watch → 后端每 1-2s RPC `watch_poll(path, byteOffset)` →
  helper 打开文件读 `byteOffset..EOF` 返回字节 → 本地按原 `watch.rs` 逻辑增量拼 JSONL 解析。
- 会话没在跑时轮询立即停（资源零开销）。

### 4.4 Resume / PTY 的远程形态

现有 `pty_spawn` 在本地 `cwd` 起进程。远程分支：

```
本地:  xterm.js ←pty→ ssh <host> -- sh -lc 'cd <remote-cwd> && claude --resume <id>'
```

`AgentCommand::to_posix_shell()` 已产出安全引号后的命令串，直接拼进 `ssh` 的远端命令即可；
路径是远程路径，`lib.rs` 里「`cwd` 必须 `is_dir()`」的本地校验要改成 RPC `check_dir`。

### 4.5 前端改动点（最小集）

| 文件 | 改动 |
|------|------|
| `src/types.ts` | 加 `Host` 接口 + `HostGroup`；`Agent` 不变 |
| `src/api.ts` | 新增 `host*` invoke 封装；现有调用无需加 host 参数（后端全局 currentHost） |
| `src/components/Sidebar.vue` | 顶部主机切换条 + group 折叠（复用现有 worktree 折叠交互） |
| `src/components/`（新增） | `HostManagerModal.vue` |
| `src/App.vue` | 维护 `currentHost` 状态；切主机时重置项目/会话（仿 `switchAgent` 现有逻辑） |
| `src/settings.ts` | `enabledHosts` / `hostOrder` 持久化（仿 agent 偏好） |

> 不采用「每个 invoke 都传 hostId」—— 命令签名改动面太大。用后端全局 `currentHost`
> 路由（VSCode「连接了一个远端」的单上下文模型），前端只需管「当前连的是哪台」。

### 4.6 回收站 / 书签 / 书签级权限

- 回收站：helper 内天然落在远程 HOME，**零改动**复用 `trash.rs`。
- 书签（`bookmarks.rs`）：按 `agent` 维度存本地。远程书签建议按主机隔离（`bookmark:<hostId>:<path>`），
  避免多机路径混淆；Phase 2 再处理。

### 4.7 构建 / 发布

- helper 需要按目标机架构出包：Linux x86_64 / aarch64 各一（CI 加 cross 或 `cargo zigbuild`）。
- App 内嵌 helper 二进制或作为 release asset；Phase 4 自动部署时校验版本号。

---

## 五、风险与对策

| 风险 | 影响 | 对策 |
|------|------|------|
| 远程无 helper 二进制 | 连不上 | Phase 4 自动 scp 部署；连接前 `which` 探测并提示 |
| 跨平台交叉编译 | 发布复杂度 | CI 用 `cargo-zigbuild`/cross 出 Linux x86_64 + aarch64 |
| 大会话读取慢 | 体验 | 结果缓存 + 只读需要的行；分页与本地一致 |
| Windows 客户端 shell 差异 | resume/chat 不稳 | 遵守 CLAUDE.md 的 PowerShell INVARIANTS；远端命令走 POSIX 但本机启动 `ssh` 用 `where.exe` |
| 长连接被远端断开 / 超时 | 状态不一致 | `ping` 心跳 + 失败自动重连（保留 currentHost）；`BatchMode` 防挂起 |
| 路径穿越 / 注入 | 安全 | helper 复用本地全部校验；RPC 行协议无 shell 拼接（除显式 CLI 命令，均走 `AgentCommand` 引号） |
| 多主机串行搜索慢 | 搜索体验 | Phase 4 每主机独立连接并行 |

---

## 六、改动文件清单（预估）

**后端（Rust）**
- `src-tauri/Cargo.toml`：加 bin target `cc-sv-remote`；`agents/trash/stats/util` 对外可见
- `src-tauri/src/bin/cc-sv-remote.rs`（新）：RPC 主循环
- `src-tauri/src/remote/mod.rs`（新）：Host / hosts.json / RemoteHub / 路由
- `src-tauri/src/remote/ssh.rs`（新）：SSH 长连接 + 行 JSON 编解码
- `src-tauri/src/remote/host_source.rs`（新）：`SessionSource` 远程实现
- `src-tauri/src/lib.rs`：`resolve_source(hostId, agent)`、新增 host 命令、watch/pty/chat 远程分支
- `src-tauri/src/watch.rs` / `pty.rs` / `agent_chat.rs`：远程分支

**前端（TS/Vue）**
- `src/types.ts`、`src/api.ts`、`src/settings.ts`
- `src/components/Sidebar.vue`、`src/App.vue`
- `src/components/HostManagerModal.vue`（新）

---

## 七、实施顺序建议

1. **Phase 0**（半天）：先把 `cc-sv-remote` 跑通，验证「远程跑同一套解析」成立 —— 这是整个方案的地基。
2. **Phase 1**（2-3 天）：主机管理 + 分组 + 只读浏览，先让「看」远程会话成立。
3. **Phase 2**（2 天）：读写管理（重命名 / 回收站 / 删除）。
4. **Phase 3**（3-4 天）：实时 tail + resume/chat + 统计，补齐「用现有功能管控」的完整闭环。
5. **Phase 4**（按需）：自动部署、多 agent 探测、并行、Windows 打磨。

> 建议每阶段以「验收」为准单独合入，Phase 0 先行验证再进入后续投入。
