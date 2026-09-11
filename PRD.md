# PRD · 需求契约

> 由产品经理与用户讨论确认后定稿（2026-09-10）。会随讨论演化。
> 与 `AGENTS.md`（不变项）互补：本文件管"需求与走向"，`AGENTS.md` 只存不会变的东西。

## 一句话定位

sessions-viewer 是 macOS 桌面端（Tauri 2）统一浏览/查看/回收本地与远程主机 coding agent 会话与项目文件的工具；本轮迭代聚焦会话读取性能、关注状态与打开路径两处 bug、以及一批文件浏览/关注列表交互补齐。

## 需求来源

`needs/20260910`（用户验收 20260902 迭代后提出的 10 条，其中 ⑤⑩ 为上轮验收反馈修正）。原始 10 条合并为 9 个工作项（原 ①② 同根因合并）。

## 解决的问题

- 点击会话 = Rust 端一次性全量解析整个 JSONL 传前端，大会话卡顿甚至卡死（几百 MB 会话完全打不开）
- 关注会话后状态一直显示空闲（hook 信号不可靠时无兜底）
- 本机 opencode 会话从关注列表点开，落在该目录的会话列表而非会话页
- 文件浏览缺少右键复制路径 / Finder 打开；布局切换按钮是纯图标，用户找不到
- 关注列表不能拖拽排序；ChatView 没有关注入口；预览区不能右键复制选中；关注面板高度固定

## 功能范围（本轮 9 项）

1. **会话读取性能**（原 ①②）
   - 打开会话只解析**尾部 ~200 条**消息，ChatView 向上滚动按需加载更早批次（分页）
   - 解析结果缓存（按 path+mtime+size 失效），二次打开秒开
   - 单条超大消息（如几十 MB tool output）后端截断载荷 + 前端折叠展示，不整条传输
   - 远程主机同样受益（避免整文件 cat/scp；可按字节窗口取尾部）
   - 必须保持现有实时 tail（watch_session）行为：新消息照常追加到已加载窗口
2. **关注状态修复**：hook 信号优先，新增**文件活动兜底**——transcript 文件近 15s 有写入 = working，持续无写入 = idle；本地/远程统一（远程本无 hook，兜底同时解决远程永远 unknown）
3. **关注项打开必达**（原 ⑩，本机 opencode 场景）：点击关注项必须直达会话内容（优先聚焦已有该会话的 tab：终端或 ChatView），失败回落 ChatView 只读回放，绝不落在会话列表；排查 `openOrFocusTui` 对 opencode 的静默失败路径
4. **文件浏览右键菜单**：复制完整路径（本地/远程都支持）；本地额外「在 Finder 中打开」（`open -R`）；文件与文件夹都支持；零新依赖
5. **布局切换显眼化**（原 ⑤）：改成**带文字的分段控件**（左右 | 上下）放工具栏显眼位；默认左右
6. **关注列表拖拽排序**：会话条目可上下拖拽，顺序持久化 localStorage
7. **ChatView 关注按钮**：工具栏加关注/取关，复用列表同款逻辑与 20 条上限，状态双向同步
8. **预览区右键复制选中内容**：有选中 → 复制选中；无选中置灰；文本/代码/markdown 渲染区适用
9. **关注面板高度可拉伸**：底部拖拽手柄，高度持久化 localStorage

## 非目标

- 不做会话内容的数据库化/索引化存储
- 不重打包 app（用户自行验收）

## 第一个检查点（最小可演示里程碑）

9 项全部实现，`cargo test` + `npm run build`（vue-tsc）+ `npm run test:run` 全绿，无回归。

## 研究结论清单（engineer 开工必读）

> PM 已完成两轮代码摸底，结论落盘如下，engineer 实现前**必须**先读；实现中新增研究也在此登记。

| 研究主题 | 一句话结论 |
| --- | --- |
| 会话读取链路 | 点击会话 → `App.vue:2129 loadSessionTab` → `api.readSession`（`src/api.ts:147`）→ Rust `read_session`（`lib.rs:323`）→ `resolve_source().read_session_at` → 各 agent `read()` 全量逐行 serde 解析成 `Vec<Msg>` 一次返回，无上限/截断/分页 |
| 可复用机制 | `watch_session` 增量 tail（`watch.rs:134`，notify + 2s 轮询，mtime+size 指纹短路 `watch.rs:408`）；`scan()` 前缀启发式 + rayon + `SCAN_CACHE`（`claude.rs:1293`）；`read_text_file` 的 maxBytes+truncated 模式（`lib.rs:1960`）；远程 `with_temp`/`cat_to_temp` 全量中转（`host_source.rs:215`，分页后应改为字节窗口） |
| 运行状态判定 | 列表 badge 数据源 = CLI turn hook 信号（`turn.rs:534 install_turn_hooks` → signal 文件 → emit `terminal-turn://state` → `sessionWatch.ts:294` 映射 started/working/completed/done）；hook 只装本机、会话启动早于装 hook / turn 开始早于关注 → 永远 idle；远程无 hook 永远 unknown（`sessionWatch.ts:159-167`） |
| 关注列表结构 | 扁平数组 `WatchedSession`（`sessionWatch.ts:15-24`），localStorage `sessionWatch:v1`，上限 20，按 createdAt 倒序固定排（`SidebarWatchList.vue:18-26`），无拖拽、无高度调节（collapsed 折叠除外） |
| 关注项打开路径 | `App.vue:2289 openWatchSession`：本机 → `openOrFocusTui`（`terminals.ts:1666`，resume 进终端 tab）；远程 → `openChat` 直达 ChatView；用户报告本机 **opencode** 落在会话列表 = openOrFocusTui 静默失败回落，需排查并保证必达 |
| 文件浏览器 | 无右键菜单（全 src 仅 SessionsView 有 contextmenu 先例 `SessionsView.vue:646`）；预览 markdown v-html / code shiki pre / 纯文本 pre（`FileExplorerView.vue:522-536`），原生 getSelection 可用；布局切换现为主工具栏第 5 个纯图标按钮（`FileExplorerView.vue:434-441`），key `fileExplorer.layout`，默认 row |
| 剪贴板 | `navigator.clipboard` 仓库已广泛使用（`codeCopy.ts:61`、`ChatView.vue:982`、`App.vue:2876` 等），零新依赖 |

## 确认状态

**已确认（2026-09-10，用户：确认）**
