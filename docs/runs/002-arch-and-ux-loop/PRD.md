# PRD · 需求契约

> 这是「产品经理」与用户讨论打磨的产物，会随对话演化。由用户确认后才定稿。
> 与 `AGENTS.md`（不变项）互补：本文件管"需求与走向"，`AGENTS.md` 只存不会变的东西。
> 本文件属于某一轮任务，**放在 `docs/runs/002-arch-and-ux-loop/` 里**，项目根的 `PRD.md` 是指向它的指针。

## 所属轮次
- 轮次：002-arch-and-ux-loop
- 开轮日期：2026-10-29

## 一句话定位
围绕 `merge/upstream-v0.6.1` 做一次「架构解耦 + 性能合并 + 回收站体验闭环 + 测试稳固」的综合升级，减少未来合并上游时的冲突面并补齐文件软删除还原闭环。

## 解决的问题
1. `src/App.vue`（5720 行）、`src/style.css`（11273 行）和 `src-tauri/src/lib.rs`（3488 行）混杂了 fork 专属逻辑，每次合并上游产生 20+ 文件冲突。
2. `src-tauri/src/lib.rs` 中各命令重复手写 `host.filter(...)` 与本地/SSH 分发，容易漏接。
3. 关注列表每 5s 对每个关注项逐条调 `session_file_mtime`，若有多个远程关注项会产生 N 次独立 SSH 进程开销。
4. 通用文件在文件浏览器里被软删进 `~/.claude/.session-viewer-trash/`（`agent: "file"` / 非会话项）后，回收站 UI 只显示会话，无法在界面里看到或一键还原已删文件。
5. 全量跑 Vitest（117 文件）高负载下 `export.test.ts`（mermaid 渲染）和 `format.test.ts`（大容量缓存测试）偶发超时（默认 5000ms）。

## 目标用户
本人（macOS 深度使用多 coding agent CLI + 远程 SSH 主机的开发者）。

## 核心价值
架构更干净（后续合上游少冲突）、远程轮询更轻快（SSH 批量合并）、误删文件可一键找回（回收站闭环）、测试一键全绿。

## 功能范围
1. **Fork 增量模块与样式解耦（收敛版）**：
   - 将 `src/style.css` 尾部的 fork 专属样式（关注右键菜单、文件浏览器扩展等）抽离到 `src/styles/fork.css` 并由 `src/main.ts` 引入。
   - 将 `src/App.vue` 中成块的 fork 关注列表打开/高亮投影逻辑（`openWatchSession` + `currentViewing` 同步）抽离到独立 composable `src/useWatchOpen.ts`，不改动上游主干状态结构。
2. **后端 `resolve_source` 与 host 分发收敛**：
   - 在 `src-tauri/src/lib.rs` 提取统一的 `normalize_host(host: Option<String>) -> Option<String>` 与 `resolve_source(agent: &str, host: Option<&str>) -> Result<Box<dyn SessionSource>, String>` 辅助函数，收敛重复的 `host.filter(|h| !h.is_empty())` + `remote::host_source` / `agents::source` 分支。
3. **关注列表 mtime 轮询按主机批量合并**：
   - 后端新增 `batch_session_file_mtime(items: Vec<SessionMtimeQuery>) -> Vec<u64>` Tauri 命令：本机项直接查本地 `session_activity_mtime`；远程项按 `host` 分组，单台远程主机一次 SSH 往返批量拿回所有关注项的活跃时间戳（POSIX `stat` + `sqlite3` / Windows PowerShell 批量查询）。
   - 前端 `src/sessionWatch.ts` `pollWatchFileActivity` 改调 `batchSessionFileMtime`，保留 `sessionFileMtime` 兼容单测。
4. **回收站通用文件展示与一键还原（本地 + 远程）**：
   - 后端 `trash::list_in` / `trash::restore_in` 及 `remote::remote_trash_list` / `remote::remote_file_soft_delete` / `remote::remote_trash_exec("restore")` 支持 `agent == "file"` 的通用文件/文件夹回收站条目（远程 `remote_file_soft_delete` 同步写 `.meta` 旁车文件，包含 `agent: "file"`, `originalPath`, `deletedAt`, `isDirectory`）。
   - 前端 `TrashView.vue` 顶部增加 L1 确认的「会话 / 文件」带文字分段切换（含各自计数），在「文件」切页下展示已删通用文件/目录卡片，支持一键恢复、永久删除、批量恢复/删除（文件项不触发会话预览打开）。
5. **消除高负载下偶发超时的脆弱测试**：
   - `vitest.config.ts` 配置合理的 `testTimeout: 15000` / `hookTimeout: 15000`，并优化 `test/format.test.ts` 中大字符数缓存淘汰测试的构造开销。

## 第一个检查点（最小可演示里程碑）
5 项全部落地，`cargo test` + `npm run build` + `npm run test:run` 全量通过且零回归。

## UI/UX 设计决策（前端项目才填，无前端写"无"）
- 设计级别：**L1 组件小改**（仅 `TrashView.vue` 顶部新增「会话 / 文件」分段切换与文件卡片展示）
- 视觉风格：严格沿用现有 Codex 中性 token（`--surface`, `--surface-hover`, `--border`, `--text`）与带文字分段按钮样式（同 `FileExplorerView` 布局切换）
- 配色 / 字体：复用现有 CSS 变量与系统/等宽字体栈，不引新 token
- 设计 token 出处：`src/style.css`
- 用户确认结果：**方案 A（回收站顶部加「会话 / 文件」带文字分段切换，本地+远程通用文件均支持列表与还原）**

## 需求批判（定稿前 RedTeam 轻量批判，v4）
- 最强反驳 1：若对 `App.vue`（5720 行）做激进大拆，下次合并上游反而会因为整块函数搬家导致 git 无法自动三方合并，冲突更难解。→ **应对**：只把 fork 独有增量块（关注打开/高亮、fork 样式）平迁到独立文件，不动上游原有函数位置。
- 最强反驳 2：远程关注项批量查 mtime 若混有文件型 JSONL 和 SQLite 型 `opencode://`，单条命令拼接不当容易因单个路径不存在导致整批失败。→ **应对**：批量脚本内逐项独立输出 `<idx>\t<mtime>` 并容错 `0`，单条失败绝不影响同主机其它关注项。
- 最强反驳 3：远程 `remote_file_soft_delete` 之前只 `mv` 文件没写 `.meta`，导致远程删掉的通用文件不知道原路径，没法还原。→ **应对**：本次同步给 `remote_file_soft_delete` 补写 `.meta` JSON（含 `originalPath` 和 `deletedAt`），让本地和远程通用文件回收站格式完全对齐。
- 推荐 / 结论：**按收敛后的 5 项范围执行（用户已确认）**。

## 研究结论清单（engineer 开工必读）
| 研究主题 | 结论文件 | 一句话结论 |
| --- | --- | --- |
| Fork 样式与 App.vue 边界 | `src/style.css:11240-11273`, `src/App.vue:432-467, 2735-2820` | Fork 新增的关注菜单样式在 `style.css` 最底部，关注打开与高亮在 `App.vue` 独立成段，抽离为 `src/styles/fork.css` 与 `src/useWatchOpen.ts` 对上游侵入最小 |
| 后端 host 分发模式 | `src-tauri/src/lib.rs:280-430, 1025-1065` | 20+ 处命令重复写 `let host = host.filter(\|h\| !h.is_empty());` 与 `remote::host_source` 分支，可用 `normalize_host` + `resolve_source` 统一 |
| 关注列表 mtime 轮询链路 | `src/sessionWatch.ts:411-430`, `src-tauri/src/lib.rs:362-370`, `src-tauri/src/remote/host_source.rs:849-898` | 当前 `Promise.all` 逐条调 `session_file_mtime`，改为 `batch_session_file_mtime` 按 `host` 聚合后单次 SSH 脚本可消除 N 倍 SSH 进程开销 |
| 通用文件回收站现状 | `src-tauri/src/trash.rs:283-336, 376-530`, `src-tauri/src/remote/mod.rs:717-864, 1110-1150` | 本地 `soft_delete_file` 已写 `agent:"file", storageKind:"file", isDirectory` 的 `.meta`，但 `list_in` 因 `!is_jsonl` 跳过了它且 `restore_in` 调 `agents::source("file")` 会报错；放行 `agent == "file"` 并补齐远程 `.meta` 即可打通 |
| Vitest 偶发超时根因 | `vitest.config.ts:14`, `test/export.test.ts`, `test/format.test.ts` | 默认 5000ms timeout 在 117 文件并发抢 CPU 时不够 mermaid 首次初始化与大文本循环使用，调至 15000ms 即可稳定 |

## 确认状态
> 用户对该契约的确认：**已确认（2026-10-29）**
