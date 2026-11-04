# DECISIONS.md - 决策日志

> 规则：
> - AI 每次自主决策**必须**记录（背景 / 选项 / 推荐 / 结果）
> - 用户的每次纠正**必须**记录在「用户纠正记录」区——说一次永远生效，AI 每次开工先读
> - 最新的放最上面

## ⚠️ 待用户确认的决策

- （无）

> **读完即清**：用户在某个检查点评审并批准后，把本区的待确认项**全部清空或置为（无）**。若本区非空，协作面板会认为项目"停在等待用户拍板"。评审动作要记入下方「决策记录」。

## 决策记录

### [002-arch-and-ux-loop] 2026-10-29 · 检查点评审批准（选择方案 A：先在分支本地验收）

- 背景：工程到达 `[[CHECKPOINT]]`，用户回复 `a` 选择方案 A（先在当前 `merge/upstream-v0.6.1` 分支启动应用体验验收，满意后再合入 `main`）。
- 结果：✅ 待确认区保持清空，保持当前分支状态与代码不动、不重打包，供用户本地验收。

### [002-arch-and-ux-loop] 2026-10-29 · 完成 5 项架构瘦身与体验闭环落地 + 知识沉淀

- 背景：按用户确认的 002 轮 PRD 与 L1 设计方案执行全部 5 项改造。
- 落地结果：
  1. **Fork 增量抽离**：新增 `src/useWatchOpen.ts`（含 `test/useWatchOpen.test.ts`）与 `src/styles/fork.css`，从 `src/App.vue` 和 `src/style.css` 剥离 fork 专属逻辑。
  2. **后端 host 分发收敛**：`src-tauri/src/lib.rs` 统一走 `normalize_host` 收敛 19 处重复分支。
  3. **远程关注 mtime 批量轮询**：新增 `batch_session_file_mtime` Tauri 命令与 `remote::remote_batch_session_mtime`（POSIX `stat` / Windows PowerShell + `opencode` `WHERE id IN (...)` 批量合并），前端 `sessionWatch.ts` 单次调用完成轮询。
  4. **回收站「会话 / 文件」分段切换与还原闭环**：`trash.rs` 与 `remote/mod.rs` 支持 `agent: "file"` 的列表、还原、永久删除（远程软删补齐 base64 写入 `.meta`）；`TrashView.vue` 与 `trashToolbar.ts` 落地「会话 / 文件」带文字分段切换（四语 i18n 齐全）。
  5. **测试稳固**：`vitest.config.ts` 设置 `testTimeout: 15000` / `hookTimeout: 15000`，全量 118 文件 / 1858 用例一次全绿。
- 本任务沉淀 → 见 `docs/decisions-archive/arch-and-ux-loop.md`。

### [002-arch-and-ux-loop] 2026-10-29 · 开启 v4 第二轮：架构瘦身与体验闭环（PRD 确认 + RedTeam 批判 + L1 设计拍板）

- 背景：基于 `merge/upstream-v0.6.1` 代码诊断，用户拍板按「三角色驱动 v4」全量落地 5 项改进建议（1. 拆分巨石文件解耦 fork 逻辑；2. 后端 `resolve_source` 收敛 host 分发；3. 关注列表 mtime 按主机批量轮询；4. 回收站补齐通用文件展示与还原；5. 修复高负载偶发超时测试）。
- RedTeam 批判与收敛：
  1. `App.vue` 若激进大拆反而放大未来合并上游的三方冲突 → **只抽离 fork 专属逻辑（`useWatchOpen.ts`、`styles/fork.css`），不动上游主干函数位置**。
  2. 远程批量查 mtime 需容忍单条路径缺失或混合 `opencode://` → **按 host 分组后单次 SSH 脚本逐条输出 `<idx>\t<mtime>`，失败回落 0，互不阻塞**。
  3. 远程 `remote_file_soft_delete` 原先未写 `.meta` 导致无法还原 → **补写 `.meta`（含 `agent: "file"`, `originalPath`, `deletedAt`, `isDirectory`），与本地 `soft_delete_file` 格式对齐**。
- L1 设计拍板（回收站通用文件 UI）：
  - 候选：A. 回收站顶部加「会话 / 文件」带文字分段切换（推荐） B. 混排加标签 C. 下拉筛选
  - 结果：✅ 用户确认 **方案 A（带文字分段切换）** + **同时支持本地与远程主机**。

### 2026-10-23 · 合并上游 v0.6.1（分支 merge/upstream-v0.6.1，未进 main）

- 背景：上游 v0.3.27→v0.6.1（工具管理页 / 项目文件工作区 / Pi 增量与后台打开 / Codex 压缩历史 / Antigravity 等，约 72k 行），26 个文件冲突。用户问"要不要跟主版本合并"时本地迭代已落盘（main 已快进到 2dc795b 并推送），遂开新分支合并。
- 冲突解决原则（沿用 2026-09-11）：**保留 fork 的远程 SSH 架构（host 参数 / remote 分发）+ 吸收上游新功能与修复**。要点：
  - codex.rs：全量读取改走上游 `storage::open_rollout`（顺带支持 .zst），但保持 fork 通用解析器架构；整包读取改严格迭代（坏压缩包冒泡 Err，上游 corrupt_zstd 用例锁定），分页窗口 `parse_page_lines` 仍跳过坏行；`load_title_index()` 更名后分页入口用 `storage::codex_home()` 默认 root（与旧语义一致）
  - lib.rs：`session_tree` 保留三参 host 版（覆盖上游两参版）；新增上游 `read_pi_session_page`（连带 invoke 注册）；types import 取并集；`mod tools` 加入
  - App.vue：`loadSessionTab` 分支按 agent 分流（pi 走上游增量、其余走 fork 分页），watcher 基准 `knownCount` 取并集（pi 用 piMessageCount、分页窗口传 undefined）；PaneActions 提供函数取并集（openFileTab + openProjectEditor 等六个全留）
  - ChatView/SessionsView：只读 props 与卡片按钮取并集（关注星标 + 后台打开共存，卡片按钮数 6/8/7→7/9/8，chat 按钮采纳上游 history-only 守卫）；PaneContent 采用上游导航布局 + 双方 props
  - Sidebar：采用上游 SidebarFooter（设置/release/工具），主机按钮以前置项并入（footer 测试相应更新）
  - README/CHANGELOG 取上游结构 + 保留 fork 特性段落；package-lock 对齐 0.6.1（与 package.json/tauri.conf/Cargo.toml 一致）
- 结果：✅ `cargo clippy -D warnings` 0 错 + `cargo test` 1007 + `vitest` 1852（117 文件）+ `npm run build` 全绿。**未进 main、未推送**，等用户评审后再定。

### 2026-09-25 · 文件浏览器「新建/编辑」入口显眼化 + 右键菜单补齐（用户验收后追加）

- 背景：用户提出「我想可以添加文件，并且可以编辑内容」。摸底：能力其实已存在（顶栏图标按钮新建、预览区铅笔图标编辑，`file_create`/`file_write_text` 本地+远程全通），但入口全是纯图标按钮、右键菜单里也没有——与用户 2026-09-10「纯图标按钮用户找不到」的纠正同根。用户在选项中确认：文件浏览器入口不显眼。
- 选项：A. 只做入口显眼化（纯前端） B. 显眼化 + 右键菜单补「新建/编辑/重命名/删除」（含新 Rust 命令 `file_rename`，本地+远程）
- 推荐：B → ✅ 按 B 执行。方案：
  - 顶栏「新建文件」「新建文件夹」与预览区「编辑」改带文字按钮（沿用 layout switch 带文字先例，`.fe-btn-labeled`）
  - 右键菜单：文件条目 = 编辑/重命名/复制路径/Finder/删除；文件夹条目 = 重命名/复制路径/Finder/删除；列表空白处 = 新建文件/新建文件夹；预览区 = 编辑（可编辑时）+ 复制选中——全部复用 `.fe-ctx-menu` fixed 浮层
  - 命名弹窗泛化 createDialog → nameDialog（create/rename 共用，rename 预填原名）
  - `file_rename(path,new_path,host)`：同目录校验 + 源存在/目标不存在；远程 `remote_file_rename`（posix `mv` / win `Move-Item`，复用 `remote_path_exists`/引号 helper）；零新依赖
  - 右键「编辑」：先 `openFile` 再按 `editable` 判定，不可编辑（二进制/超大截断）弹 toast 说明
- 结果：✅ 已实现。`cargo test` 587（新增 4 个 rename 单测）+ `npm run build` + 新增 `FileExplorerView.test.ts` 8 用例全过；全量 vitest 在高负载（load ~30）下 export/format 两个已知偶发超时测试挂，已用未含改动的基线对照排除本改动影响（基线挂 6、本次挂 2，单跑均绿）。未重打包，等用户验收。

### 2026-09-11 · 合并上游 v0.3.27（分支 merge/upstream-v0.3.27，未重装）

- 背景：上游 14 个新提交（v0.3.26→v0.3.27），核心是 **24GB 内存暴涨 + 磁盘无限占用大修复**（watch 线程封顶 / view tab 逐出转快照 / Shiki 缓存按字节 / 图片落盘缓存 / 回收站 30 天保留 / 存储与诊断面板）+ codex 列表 800ms→40ms + 列表滚动位置保持（v-show 常驻）。用户在独立分支合并，不影响其当前使用的 app（安装包仍是 a92bd33 构建）。
- 冲突解决原则（20 个文件）：**保留 fork 的远程 SSH 架构（host 参数 / remote 分发）+ 吸收上游内存/性能/UX 修复**。要点：
  - watch.rs：采纳上游 poll_stop/retire/幂等订阅/knownCount/emit_main；远程轮询 `watch_remote_session` 重写到新架构上（幂等短路 + known_count baseline + poll_stop + 截断保留）
  - lib.rs：上游 async 命令 + image_cache::externalize + known_count，叠加我们的 host 分发
  - App.vue：上游 sessionScope 竞态守卫 + setTabMsgs/msgsLoaded 逐出机制，叠加我们的分页/兜底/load-error；onFocus 对分页窗口带 knownCount 校准
  - PaneContent：上游 v-show 常驻列表结构 + 回填 FileExplorerView/分页 props/关注事件/sessionListError
  - turn.rs：上游 hooks-reset 补卸载 fork 新增的 opencode watch 插件
  - AGENTS/README：保留我们的协作规则，并入上游 tauri-dev-mcp 指引与新版结构（含三条新特性描述）
- 结果：✅ `cargo test` 583 + `vitest` 1111（87 文件）+ `build` 全绿。**未重装 app**，等用户验收后再装。

### 2026-09-11 · opencode 接入 SQL 分页（用户主力 agent，本地+远程）

- 背景：分页字节窗口引擎只覆盖文件型 JSONL（claude/codex/grok）；opencode 数据在 SQLite（message/part 行），用户反馈它才是主力 agent，要求接入。
- 选项：A. 只做本地 B. 本地 + 远程统一
- 推荐：B（远程 `client.sqlite` 与本地 rusqlite 都有现成通路，共用同一份分页数学与装配函数，边际成本低）→ ✅ 按 B 执行。
- 方案：游标 `opmsg:<time_created_ms>:<message_id>`（对前端不透明）；查询走建库自带的 `message_session_time_created_id_idx`，倒序取 limit+1 条（多出的一条只做 has_older 判定后丢弃，下一页按「严格早于页内最老一条」取回，不重不漏）；parts 按 `message_id IN (本页)` 只取本页；本地/远程共用 `page_from_desc_rows` + `read_from_data`；载荷截断照其它 agent。**不做页缓存** —— 索引点查本身 O(页大小)，真实库 EXPLAIN 命中索引、页查询 ~5-9ms。
- 已知取舍：远程 sqlite3 -json 零行时无输出（区分不了「翻到头」与「库暂不可读」），一律按空页处理，下一次翻页自然重试。
- 结果：✅ `cargo test` 504（新增 4 个单测：翻页与全量一致 / 游标落点 / 坏游标回退 / 边界数学）；pi/agy/kimi 仍走回退全量（正确性不受影响，待用户需要时再接）。

### 2026-09-11 · needs/20260910 实现决策（工程师落地）

- 背景：9 个工作项进入实现。子代理连续撞平台限流，改由主会话直接实施；盘点发现**批次 1（Rust 分页）在前一会话已部分落地**（pagination.rs + claude/codex/grok/远程 host_source 适配 + 单测），本次修复其两处错贴补丁（`collected.into_iter()...` 误入 claude.rs discover_session_companions / codex.rs chat_slash_commands，正确归宿是两个分页一致性测试 helper），并补齐前端全链路。
- **会话读取性能**：Rust 分页引擎（字节窗口 + 行对齐 + 游标 `bytes:<offset>` + (path,mtime,size) 指纹缓存 LRU + 256KB 载荷截断 `truncate_msg_payloads`）复用现状；前端新增 `read_session_page` command / `api.readSessionPage` / `SessionMsgPage` 类型，`loadSessionTab` 非 pi agent 改走分页（pi 树语义保持全量），ChatView 顶部常驻零高 older-bar（v-if 会改变 listScrollMargin 实测偏移，故容器常驻）+「距底距离不变」prepend 锚定 + rAF 吸收虚拟器异步测高；窗口聚焦时对分页 tab 跳过整段重读（增量交给 session:append 事件）；行级超大消息折叠（`block.truncated` 或载荷 >96KB，live chat 不折叠）。GUI chat 预载与恢复 tab 仍走全量 read（不在本次范围）。
- **关注状态兜底**：新 command `session_file_mtime`（trait `session_activity_mtime` 默认= source_mtime；opencode 本地查 `session.time_updated`（rusqlite）、远程走 ssh `sqlite3`；文件型=文件 mtime）。前端 5s 轮询：mtime=0（不可达）不动状态；15s 内有写入 → working（可覆盖 idle/unknown/过期 done/failed/blocked）；写入停止仅回落「兜底自己置的 working」，hook/GUI chat 权威状态永不下调。顺带解决远程关注项永远 unknown。
- **关注项打开必达**：根因 = `openOrFocusTui` 首行 `if (!cwd) return` 静默返回（terminals.ts），项目列表对不上（旧版关注项 projectKey 等）时用户落在空会话列表。修复：本机关注项已有 view tab（只读/GUI chat）或 cwd 未知 → 走 `openChat`（聚焦已有 tab / 直达内容页）；cwd 已知无 tab → 原 resume 终端语义。
- **零新依赖**：剪贴板 navigator.clipboard；Finder = 既有 `reveal_in_finder`；拖拽排序 = HTML5 DnD（drop 事件才 getData）；面板拉伸 = pointer 事件。
- 关注顺序持久化 `sessionWatch:order:v1`（未拖过回落 createdAt 倒序，新关注项插最前）；面板高度 `watch.panelHeight`。
- 结果：✅ `cargo test` 500 + `npm run build` + `npm run test:run` 1032 全绿；未重打包，等用户验收。

### 2026-09-10 · needs/20260910 迭代范围与口径

- 背景：用户验收 needs/20260902 后提出 10 条新需求（needs/20260910），按三角色模式落地。PM 摸底根因后逐条给口径，用户确认两点：⑥「项目」= 关注列表会话条目本身（拖拽排序）；⑩ 场景 = 本机 opencode 会话。
- 原始 10 条合并为 9 个工作项（①② 同根因：`read_session` 全量一次性解析）：
  1. 会话读取性能：尾部优先分页（~200 条/批）+ 解析缓存（path+mtime+size 失效）+ 超大单条消息截断折叠；保持 watch_session 实时追加行为
  2. 关注状态修复：hook 信号优先 + 文件活动兜底（近 15s 有写入 = working），本地/远程统一
  3. 关注项打开必达：优先聚焦已有 tab，失败回落 ChatView，绝不落会话列表；排查 opencode `openOrFocusTui` 静默失败
  4. 文件浏览右键：复制完整路径（本地/远程）+ 本地 Finder 打开（`open -R`）
  5. 布局切换改带文字分段控件，默认左右
  6. 关注列表条目拖拽排序，localStorage 持久化
  7. ChatView 加关注/取关按钮（复用 20 条上限，双向同步）
  8. 预览区右键复制选中内容
  9. 关注面板高度可拉伸，localStorage 持久化
- 零新依赖：剪贴板走 `navigator.clipboard` 既有先例；Finder 用 std `open -R`
- 结果：✅ 用户确认开工（2026-09-10）

### 2026-09-07 · 修复：opencode 非 git 新目录的会话不出现在列表（无法关注）

- 背景：用户在本机新开文件夹 + 终端 AI，列表刷新无条目。实证：`~/.claude/projects` 8/11 后无新目录、codex 9 月无 rollout，而 `~/.local/share/opencode/opencode.db` 当天 16:02 仍在写 → 新会话是 opencode。库内该会话 `project_id='global'`（worktree=`/`）：**opencode 只为 git 仓库建 project 行，非 git 目录的会话全挂 `global`，只剩 `session.directory` 记录真实 cwd**。app 按 project 表列项目 → 新文件夹永远不出现（对照组：有 `.git` 的目录当天正常建了 project 行）。
- 选项：
  - A. 只修本地 opencode 源
  - B. 本地 + 远程 opencode 一起修（两者共用同一 SQL 语义，远程同样有此问题）
- 推荐：B（复用同一抽象，成本几乎相同）
- 结果：✅ 按 B 执行。方案：`global` 项目按 `session.directory` 拆成伪项目（dirName=`global:<dir>`，displayPath=真实目录）；目录已被真实 project 占用的并入真实项目（list_sessions/stats UNION 同目录的 global 会话），避免同路径双条目；远程 `host_source.rs` 与 `remote_search` 同步处理。前端零改动（dirName 本就 opaque，`bookmark:`/`worktree:` 前缀已有先例；书签按 displayPath 匹配天然兼容）。

### 2026-09-02 · needs/20260902 检查点评审结论（用户批准）

- 背景：工程到达 `[[CHECKPOINT]]`，用户回复「继续」= 批准本次评审。
- 三条取舍确认：
  1. 远程关注项打开行为 = 走 `openChat` 只读回放/GUI chat（非 resume 终端）→ ✅ 确认 A
  2. 本地关注项保持 resume 进终端语义，不强制统一 → ✅ 确认 A
  3. 通用文件软删不进入 App 回收站 UI（留 `.meta` 手动还原）→ ✅ 确认 A
- 结果：✅ 里程碑达成，待用户自行启动 app 验收（不重打包）。

### 2026-09-02 · needs/20260902 实现决策（工程师落地）

- 背景：4 条需求进入实现阶段，逐条定技术方案。
- **需求 1（文件浏览编辑/删除/新建）**：
  - 后端新增 3 个 Tauri 命令：`file_create` / `file_write_text` / `file_delete`，按 `host` 参数自动分发本地 fs 或远程 SSH（复用 `remote::connected_client` 与 `posix_quote`/`powershell_quote`，不另起炉灶）。
  - 本地软删走 `trash::soft_delete_file`（复用 `unique_trash_name`/`write_meta`/`move_storage`，meta 标 `storageKind:"file"` → 不污染会话回收站列表）；远程软删 `remote_file_soft_delete` 移进远端 `~/.claude/.session-viewer-trash/` 并加时间戳前缀防同名覆盖。
  - 远程写文件用 base64 传输 + 临时文件原子 `mv`（避免引号/换行/元字符问题）。
  - 编辑限 previewKind ∈ markdown/code/text 且**未被截断**（`previewTruncated` 为 true 时禁用编辑，防保存丢后半内容）；binary/image 无编辑入口，只能删/建。
  - 前端用 textarea 编辑（仓库无重型 code editor 依赖，遵循不引新依赖红线）。
- **需求 2（关注列表当前会话指示）**：
  - 判定口径与 `openWatchSession` 一致（host + agent + session 路径）。`sessionWatch.ts` 新增模块级 `currentViewing` ref + `watchItemIsCurrent`；App.vue 用 `watchEffect` 按「聚焦 pane 的 TUI tab > view tab（只读 session / GUI chat）」投影，GUI chat 无来源 transcript 时用 sessionId 兜底。
- **需求 3（远程关注直达会话页）**：
  - 本机关注项保持原语义（`openOrFocusTui` resume 进终端）；远程项改为复用「列表点开」同一套 `openChat`（ChatView 只读回放 / GUI chat），直接进会话内容页，不再落回会话列表。远程没有本地终端 TUI 可 focus，resume 语义在远程不稳定是根因。
- **需求 4（文件浏览器布局切换）**：
  - 核实：FileExplorerView `.fe-body` 本就是左右（flex row）；需求要的是支持左右/上下切换。新增工具栏切换按钮，默认左右，localStorage 持久化（key `fileExplorer.layout`）。
- 结果：✅ 已实现，`cargo check` + `npm run build` + `npm run test:run` 全绿；不重打包，等用户验收。

### 2026-09-02 · needs/20260902 迭代范围与口径

- 背景：用户要求按三角色模式落地 needs/20260902 的 4 条需求，产品经理先对接、工程师实施、完成后不重装。
- 逐条口径（已获用户确认）：
  1. **文件浏览编辑/删除/新建**：本地 + 远程主机都支持；新建文件/文件夹、删除全部文件类型，删除一律进共享回收站（`~/.claude/.session-viewer-trash/`），绝不直接 rm；编辑仅限文本/代码文件（二进制不可编辑）
  2. **关注列表当前会话指示**：在关注列表高亮当前正在查看/打开的会话条目
  3. **远程关注打开 bug**：修 `openWatchSession`，远程主机会话关注后从关注列表应直接进会话页而非落回会话列表
  4. **文件浏览器布局**：左右 / 上下布局加切换按钮
- 选项：A. 只做本地 B. 本地+远程（编辑仅文本/代码）
- 推荐：B（需求原文明确"本地 + 远程主机"，体验一致优先）
- 结果：✅ 已按推荐执行，用户确认开工

## 用户纠正记录（说一次永远生效 · 最高优先级）

- 2026-09-10：「关注列表布局切换入口」→ 必须显眼（带文字），纯图标按钮用户找不到；默认左右。
- 2026-09-10：「从关注列表点开会话」→ 必须直达会话内容页，不允许落在该目录的会话列表（本机 opencode 也一样）。
- 2026-09-02：用户「编辑/删除/新建支持范围」→ 全部文件类型（删/建），编辑限文本/代码；删除走回收站。
- 2026-09-02：用户「是否支持远程」→ 同时支持本地和远程主机。
- 2026-09-02：用户「布局改法」→ 加切换按钮（左右/上下可切换），不是直接默认改掉。
- 2026-09-02：用户「实现完成后不要重新安装/重打包 app」→ 实现后等用户验收，不重打包。

## 2026-09-22 · needs/20260922 迭代范围与口径（用户已确认）

- 背景：用户提出 3 条需求（终端打不开/落 view、关注右键打标记、非 md 预览选不中文字），PM 摸底后给选项，用户三项均选推荐。
- 逐条口径：
  1. **终端优先打开**：本机关注项一律 resume 进终端，不再"已有 view tab 就聚焦 view"；该会话开着 GUI chat tab（持独占锁）→ 自动关闭再开终端；只读 tab 不持锁保留；cwd 未知/旧数据缺 sessionId → 落 view 兜底 + toast 说明；修 `sessionId: item.sessionId || item.id`（watchId 含 \0 被后端拒）的 bug；远程项保持 view（20260902 已批准设计）
  2. **预设标记**：4 个固定彩色标记（重要/进行中/完成/搁置），右键勾选，条目彩色圆点徽章，`WatchedSession.marks?` localStorage 持久化，纯前端
  3. **预览全类型可选中复制**：`.fe-preview` 解禁 user-select；顺带给代码块加悬浮复制按钮（复用 `decorateCodeBlocks`，加可选 selector 参数）
- 选项：需求1 A. 终端优先 B. 保守修 bug；需求2 A. 预设标记 B. 自定义标签 C. 单状态；需求3 A. 顺带加按钮 B. 只修选中
- 结果：✅ 三项均按推荐 A 执行，用户确认开工
