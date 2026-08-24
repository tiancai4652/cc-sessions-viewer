# 远程 SSH 会话管理 —— 进展汇报

> 对应设计文档：[REMOTE-SSH-PLAN.md](../REMOTE-SSH-PLAN.md)
> 状态：**已完成 —— 所有 agent（含 Codex / opencode）远程支持落地，全部验证通过**

---

## 一、目标回顾

让 cc-sessions-viewer 像 VS Code Remote-SSH 一样，通过 `ssh user@host` 连到远程服务器，用**与本地完全一致的能力**管控远程主机上的 agent 会话（浏览、阅读、搜索、用量、重命名、删除、回收站、终端、聊天、实时 tail）。

## 二、方案演进（关键决策）

经过两轮迭代，最终方案是 **纯 SSH shell 命令 + 本地复用解析代码**：

| 方案 | 问题 | 结论 |
|------|------|------|
| ~~helper 二进制 RPC~~ | 需交叉编译到远程架构、需部署、跨平台坑多 | 放弃 |
| **纯 SSH shell 命令** | 无 | ✅ 采用 |

**核心原理**：每条操作 = `ssh -o ControlMaster <target> -- sh -lc '<shell 命令>'`。读操作把远程 JSONL `cat` 到本地临时文件，复用本地已有的 agent 解析代码——解析逻辑零重复，且与本地结果完全一致。

## 三、已实现功能

| 能力 | 实现方式 |
|------|---------|
| 连接主机 | 只需 `user@host` / ssh 别名，ControlMaster 复用连接 |
| 列项目 / 会话 | 文件型：`ls`/`find` + `stat`；opencode：`sqlite3 -json` 查询 |
| 阅读会话 | 文件型：`cat` → 本地临时文件 → 本地 agent 解析；opencode：`sqlite3 -json` 查 message+part 表 → `read_from_data` 复用 |
| 搜索 | 文件型：`grep -ril` 预筛；opencode：SQL `instr` 命中查询 |
| Token 用量 | 文件型：`cat` → 本地 `session_usage`；opencode：SQL 查询 |
| 重命名 | 文件型：`cat` → 本地生成追加行 → `echo >>` 远程；opencode：远程 `UPDATE` |
| 软删 / 恢复 / 硬删 | 文件型：远程 `mv` / `rm`，回收站落远程 `~/.claude/.session-viewer-trash/`；opencode：远程 `DELETE` |
| 内嵌终端 / 外部 resume | 本地 PTY 起 `ssh -- sh -lc 'cd <cwd> && <cli>'` |
| GUI 聊天 | `ssh` 作为子进程，事件流透传 |
| 实时 tail | 文件型：每 2s 远程 `cat` 轮询；opencode：轮询 db 文件 |
| 主机管理 UI | 侧栏切换条 + HostManagerModal（增删改连） |

## 四、支持 agent 清单

| Agent | 存储 | 远程方式 | 前置条件 |
|-------|------|---------|---------|
| Claude | JSONL 文件（`~/.claude/projects/`） | `cat` + `find`/`stat` | 无 |
| Codex | JSONL 文件（`~/.codex/sessions/`） | 首行 `head -1` 提取 meta + 按 cwd 分组 | 无 |
| Grok | JSONL 文件（`$GROK_HOME/sessions/`） | `cat` + `find`/`stat` | 无 |
| Kimi / Pi / agy | JSONL 文件 | `cat` + `find`/`stat` | 无 |
| **opencode** | SQLite 库（`opencode.db`） | `sqlite3 -json` 远程查询，结果本地复用解析 | **远程需装 `sqlite3` CLI** |

## 五、关键修复

1. **stat 平台判断错误**：`cfg!(target_os)` 按**本地**平台编译期选 `stat -f`/`stat -c` → 改为远程运行时自适配 `stat -c '%Y' ... || stat -f '%m' ...`。
2. **`find -printf`** GNU 特有 → 改为 `find | while read` + 自适配 stat。
3. **Codex/opencode 拦截**：之前被 `shell_supported()` 一刀切拦截，现已实现完整支持。
4. **opencode 搜索 `instr` 用 `%` 通配符**：`instr` 是字面匹配合，`%` 是字面量 → 修复为直接传入原始查询词。

## 六、验证结果（全绿）

| 检查项 | 结果 |
|--------|------|
| `cargo check` | ✅ 0 错误 |
| `cargo test` | ✅ 461 通过 |
| `vue-tsc --noEmit` | ✅ 0 错误 |
| `npm run test:run` | ✅ 1015 通过 |
| `npm run build` | ✅ 构建成功 |
| 远程 shell 命令（BSD + GNU stat 双平台） | ✅ 实测通过 |

## 六、改动清单

- **新增**：`src-tauri/src/remote/{mod,ssh,host_source}.rs`、`src/hostState.ts`、`src/modals/HostManagerModal.vue`
- **删除**：`src-tauri/src/bin/cc-sv-remote.rs`（helper 二进制）+ Cargo.toml `[[bin]]`
- **修改**：`lib.rs`（约 17 个命令加 `host` 路由）、`api.ts`、`App.vue`、`Sidebar.vue`、`watch.rs`、`agent_chat.rs`、`types.rs`/`types.ts`、4 个 locale 文件、2 个测试文件

## 七、已知限制（诚实清单）

- 远程统计（`agent_stats`）、会话树、原始导出暂不支持
- 远程 tail 为轮询（2s），非文件系统事件
- 远程 fork 会话暂不支持
- opencode 远程回收站暂不支持（opencode 会话是虚拟路径，非文件）
- **opencode 远程需远程主机装有 `sqlite3` CLI**（Codex 及其它 agent 无此要求）

## 八、使用方式

```
1. 侧栏点「+」→ 输入 user@host / 别名 → 保存
2. 点「连接」→ 自动探测可用 agent
3. 侧栏切主机 → 浏览/搜索/管理，与本地一致
```

文件型 agent 无需在远程安装任何东西；opencode 需远程装有 `sqlite3`。
