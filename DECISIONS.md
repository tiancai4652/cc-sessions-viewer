# DECISIONS.md - 决策日志

> 规则：
> - AI 每次自主决策**必须**记录（背景 / 选项 / 推荐 / 结果）
> - 用户的每次纠正**必须**记录在「用户纠正记录」区——说一次永远生效，AI 每次开工先读
> - 最新的放最上面

## ⚠️ 待用户确认的决策

- （无）

> **读完即清**：用户在某个检查点评审并批准后，把本区的待确认项**全部清空或置为（无）**。若本区非空，协作面板会认为项目"停在等待用户拍板"。评审动作要记入下方「决策记录」。

## 决策记录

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

- 2026-09-02：用户「编辑/删除/新建支持范围」→ 全部文件类型（删/建），编辑限文本/代码；删除走回收站。
- 2026-09-02：用户「是否支持远程」→ 同时支持本地和远程主机。
- 2026-09-02：用户「布局改法」→ 加切换按钮（左右/上下可切换），不是直接默认改掉。
- 2026-09-02：用户「实现完成后不要重新安装/重打包 app」→ 实现后等用户验收，不重打包。
