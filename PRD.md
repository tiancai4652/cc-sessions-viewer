# PRD · 需求契约

> 由产品经理与用户讨论确认后定稿（2026-09-22）。会随讨论演化。
> 与 `AGENTS.md`（不变项）互补：本文件管"需求与走向"，`AGENTS.md` 只存不会变的东西。

## 一句话定位

sessions-viewer 是 macOS 桌面端（Tauri 2）统一浏览/查看/回收本地与远程主机 coding agent 会话与项目文件的工具；本轮迭代聚焦三件体验修复：终端打开必达、关注项标记、预览区全类型可选中复制。

## 需求来源

`needs/20260922`（用户使用 20260910 迭代后提出的 3 条）+ `needs/20260925`（验收窗口期追加：文件浏览器新建/编辑入口不显眼）。

## 解决的问题

- 点关注项/会话期望进终端，实际却打开 view 界面（ChatView），或终端根本开不出来
- 关注列表没有任何标记能力，条目多了分不清轻重缓急
- 非 markdown 文件的预览区选不中文字（右键"复制选中"永远置灰）——根因是全局 `user-select: none` 没在预览区解禁

## 功能范围（本轮 3 项）

1. **终端优先打开**（用户已确认方案：终端优先）
   - 本机关注项点击：一律 resume 进内嵌终端，不再"已有 view tab 就聚焦 view"
   - 该会话若开着 GUI chat tab（持有后端独占锁，会导致 TUI spawn 失败）→ 自动关闭它再开终端
   - 只读 session tab 不持锁，保留不动
   - 终端真开不了（cwd 未知 / 旧关注项缺 sessionId）→ 落 view 兜底 + 明确 toast 说明原因（保留"必达"契约：绝不落在会话列表）
   - 修复 `sessionId: item.sessionId || item.id` 把含 `\0` 的 watchId 当 sessionId 传后端被校验拒绝的 bug
   - 远程关注项走 view 是已批准设计，不动
2. **关注项预设标记**（用户已确认方案：预设标记）
   - 固定 4 个彩色标记：重要（红）/ 进行中（蓝）/ 完成（绿）/ 搁置（灰）
   - 关注条目右键菜单勾选/取消标记；条目上显示彩色小圆点徽章
   - 数据存 `WatchedSession.marks?`（localStorage `sessionWatch:v1`，纯前端，旧数据自动兼容）
   - 仅标记展示与存储，不参与排序/过滤（非目标）
3. **预览区全类型可选中复制 + 代码块悬浮复制按钮**（用户已确认方案：顺带加按钮）
   - `.fe-preview` 解禁 `user-select: text`，markdown/code/text 预览都能拖选，右键"复制选中"生效
   - 复用 `decorateCodeBlocks`（加可选 selector 参数，默认行为不变），给预览区代码块（md 围栏 + 整文件 code）加与聊天界面一致的悬浮复制按钮
4. **文件浏览器新建/编辑入口显眼化 + 右键菜单补齐**（用户确认选项 B，2026-09-25 追加）
   - 顶栏「新建文件」「新建文件夹」、预览区「编辑」改带文字按钮（纯图标用户找不到，同 2026-09-10 纠正）
   - 右键菜单：文件 = 编辑/重命名/复制路径/Finder/删除；文件夹 = 重命名/复制路径/Finder/删除；列表空白处 = 新建文件/新建文件夹；预览区 = 编辑（可编辑时）/复制选中
   - 重命名走新后端命令 `file_rename`（同目录、源存在/目标不存在，本地 fs + 远程 SSH 分发，零新依赖）；命名弹窗 create/rename 共用

## 非目标

- 不做自定义文字标签（用户选了预设标记）
- 标记不参与排序/过滤/统计
- 远程关注项的打开语义不变（保持 view）
- 不重打包 app（用户自行验收）

## 第一个检查点（最小可演示里程碑）

4 项全部实现，`npm run build`（vue-tsc）+ `npm run test:run` + `cargo test`（第 4 项含 Rust 改动）全绿，无回归。

## 研究结论清单（engineer 开工必读）

> PM 已完成一轮代码摸底，结论落盘如下，engineer 实现前**必须**先读；实现中新增研究也在此登记。

| 研究主题 | 一句话结论 |
| --- | --- |
| 终端打开调用链 | 关注列表 → `App.vue openWatchSession`(:2451)；列表/ChatView resume → `resumeHere`(:3774)；两者汇入 `openOrFocusTui`（`terminals.ts:1729`）→ `pty_spawn`（`lib.rs:1057`）→ `pty::spawn`（独占租约 `runtime.rs:55`） |
| 落 view 的分支 | `openWatchSession`：本机项已有 view tab → 聚焦 view(:2527)；cwd 未知 → openChat 兜底(:2531)；远程项 → 永远 openChat(:2550，已批准设计)；`sessionId: item.sessionId \|\| item.id`(:2539) 旧数据传 watchId（含 `\0`）后端校验必拒 |
| 独占锁范围 | `runtime.rs:55` 只由 GUI chat（Gui owner）与内嵌终端（Tui owner）持有；只读 session tab 不持锁 → 终端优先只需关冲突的 GUI chat tab |
| 关 tab 复用点 | `removeViewTab(uiId)`（`viewTabs.ts:266`）正确释放 chat 子进程与 pane 激活态，可直接 `await Promise.all` |
| 关注列表现状 | `SidebarWatchList.vue` 无任何 contextmenu；现有右键菜单三种模式中"组件内 fixed 浮层"（`FileExplorerView.vue:87-156` + `.fe-ctx-menu` 样式 :760）最轻，直接复刻 |
| 关注项数据 | `WatchedSession`（`sessionWatch.ts:16`）localStorage `sessionWatch:v1`；加可选 `marks` 字段自动兼容旧数据；更新函数仿 `renameWatchTitle`(:256) |
| 预览选不中根因 | `style.css:429` 全局 `.app { user-select: none }`，FileExplorerView 全文件无 user-select 解禁；聊天侧 `.chat-scroll`(:3036) 已有解禁先例；右键"复制选中"菜单上一迭代已做好（`FileExplorerView.vue:103-150`），选中解禁后即生效 |
| 代码块复制按钮 | `codeCopy.ts decorateCodeBlocks` 只认 `.text-run pre.code-block`（为避开聊天 tool-use 卡片）；文件预览所有 `pre.code-block` 都是内容 → 加可选 selector 参数复用；`.code-wrap`/`.code-copy` 样式全局已有 |

## UI/UX 设计决策

- 标记徽章：条目标题旁 8px 彩色圆点（多标记并列），hover title 显示标记名——沿用关注列表极简行风格，不引入新组件
- 右键菜单：复刻 `.fe-ctx-menu` 浮层样式（surface 背景 + 边框 + 阴影），标记项 = 色点 + 名称 + 勾选态，与文件浏览器右键菜单视觉一致
- 预览代码块复制按钮：完全复用聊天侧 `.code-wrap > .code-copy` 悬浮按钮（样式与交互零新设计）
