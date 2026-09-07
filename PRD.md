# PRD · 需求契约

> 由产品经理与用户讨论确认后定稿（2026-09-02）。会随讨论演化。
> 与 `AGENTS.md`（不变项）互补：本文件管"需求与走向"，`AGENTS.md` 只存不会变的东西。

## 一句话定位

sessions-viewer 是 macOS 桌面端（Tauri 2）统一浏览/查看/回收本地与远程主机 coding agent 会话与项目文件的工具；本轮迭代为其文件浏览、关注列表补齐编辑能力、状态可见性与布局灵活性。

## 解决的问题

- 文件浏览器目前只读，无法在 app 内直接新建/编辑/删除文件与文件夹（需另开编辑器/终端）
- 关注列表只显示关注状态，看不到"当前正在看哪个会话"
- 远程主机关注的会话，从关注列表点开却落回会话列表，无法直达会话内容
- 文件浏览器目录树在上、预览在下，竖长屏幕下希望左右布局

## 目标用户

本人（macOS，深度使用 Claude Code / Codex / Grok / agy / opencode 的开发者）。GUI 文案走 i18n（zh/zh-TW/en/ja）。

## 核心价值

在会话查看器里就能完成轻量文件管理（新建/编辑/删除），关注列表一眼知道自己在哪个会话，远程与本地行为一致，布局随偏好切换。

## 功能范围（本轮 4 条）

1. **文件浏览 · 编辑/删除/新建**（本地 + 远程主机）
   - 支持新建文件、新建文件夹
   - 支持删除文件/文件夹（全部类型，本地删除进共享回收站 `~/.claude/.session-viewer-trash/`，绝不直接 rm；远程删除按既有回收站语义处理——参考 `remote::*trash*`/`soft_delete` 现成命令，不绕过 SessionSource/回收站抽象）
   - 支持编辑**文本/代码文件**（二进制不可编辑；编辑限 previewKind ∈ code/text/markdown 对应的可读文件）
   - 操作后目录列表刷新；前端走 `src/api.ts` 新加 Tauri command
2. **关注列表 · 当前会话指示**
   - 关注列表中标记/高亮"当前正在查看的会话"（跨 host/agent 唯一对应，与 `openWatchSession` 的判定一致）
3. **修复：远程关注 → 直达会话页**
   - `openWatchSession` 对远程主机的关注项，点开后直接进入会话内容页（与本地行为一致），而非落回会话列表
4. **文件浏览器布局切换**
   - 加按钮切换「左右布局」（目录树在左、预览在右）与当前「上下布局」，默认左右；偏好持久化（localStorage）

## 第一个检查点（最小可演示里程碑）

4 条需求全部实现，`npm run build`（vue-tsc）+ `npm run test:run` 通过，无回归。

## 研究结论清单（engineer 开工必读）

> 研究产生的结论落盘在此引用，engineer 实现前**必须**先读这些文件；实现中新增研究也在此登记。这治"探索完就断"。

| 研究主题 | 结论文件 | 一句话结论 |
| --- | --- | --- |
| 现有文件浏览 API / 回收站 / 远程删除路径 | 见下方「engineer 需先读的代码」 | 复用现成抽象：本地软删 `soft_delete`/trash，远程走 `remote::*`，文件 I/O 全在 Rust 端 |

### engineer 需先读的代码（关键路径）

- `src/api.ts`（Tauri command 封装；文件相关在 94-103 行附近）与 `src/types.ts`
- `src/views/FileExplorerView.vue`（当前文件浏览器，纯只读；`previewKind` 区分 code/text/markdown/image/binary）
- `src-tauri/src/lib.rs` 现有文件命令：`list_dir_files` / `read_text_file` / `read_file_base64`；软删与回收站命令（搜索 `soft_delete` / `trash`）
- `src-tauri/src/trash.rs`（共享回收站实现）
- `src-tauri/src/remote/mod.rs`：`remote_list_dir_detailed` / `remote_read_text_file` / 回收站辅助（远程删除语义）
- `src/App.vue` `openWatchSession`（约 2256 行，远程关注 bug 所在）+ `src/sessionWatch.ts` + `src/components/SidebarWatchList.vue`
- 既有关注/文件 i18n key：`src/locales/*.ts`（zh/zh-TW/en/ja 四份都要加）

## 确认状态

**已确认（2026-09-02，用户：确认，开工）**
