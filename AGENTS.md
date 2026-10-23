# AGENTS.md - AI 自主开发规则

> ⚠️ 本文件只写【不变项】。会变的东西（产品方向、功能取舍、交互设计）一律进 DECISIONS.md，不要写在这里。
> 技术细节/架构约定以仓库根目录 `CLAUDE.md` 为准（两侧冲突时以 CLAUDE.md 的架构事实为准）。

## 项目不变项

- 项目：sessions-viewer — 一个浏览/查看/回收 coding agent CLI（Claude Code、Codex、Grok、agy、opencode）本地与远程会话记录的 macOS Tauri 2 桌面应用
- 技术栈：Tauri 2 + Rust（`src-tauri/src`）+ Vue 3 + TypeScript（`src/`）+ Vite（port 1420）+ Vitest（`test/`）。类型检查= `npm run build`（vue-tsc --noEmit + vite build），无 linter
- 目标用户：本人（macOS，深度使用多个 coding agent CLI 的开发者）。GUI 文案走 i18n（zh/zh-TW/en/ja）
- 核心价值：统一、实时地查看本地 + 远程 SSH 主机的全部 agent 会话、项目文件与关注列表
- 红线：
  - 不引入未确认的新依赖 / 新框架（先问或先记 DECISIONS）
  - 不破坏现有功能；改动前后跑 `npm run test:run` 与 `npm run build`
  - 删除一律软删除进共享回收站（`~/.claude/.session-viewer-trash/`），绝不直接 `rm` 原始内容
  - 敏感信息（API key、token）不进代码库
  - 后端文件系统 I/O / JSONL 解析只归 Rust 端，前端一律走 `src/api.ts` 的 Tauri command；agent 逻辑走 `SessionSource` trait

## 协作机制（强制，不许违反）

### 1. 每次开工固定动作
1. 读本文件（不变项）
2. 读 DECISIONS.md（历史决策 + 用户纠正）
3. 读 PRD.md（当前迭代需求契约）及其「研究结论清单」
4. 检查「待确认决策」→ 按推荐值继续，不等用户

### 2. 默认前进原则
- 遇到方向性问题：自己分析 → 给 2~3 个选项 → 选推荐项**继续执行**
- 禁止停下来等用户；宁可做错方向，不可卡住
- 决策记入 DECISIONS.md（背景 / 选项 / 推荐 / 结果）

### 2.5 待确认区维护（强制）
- 用户在某次评审**批准后**，必须清空 DECISIONS.md 的「待用户确认的决策」区，并把评审结论记入「决策记录」。

### 3. 检查点
- 当前里程碑：needs/20260910 的 9 项需求全部落地且 `cargo test` + `npm run build` + `npm run test:run` 通过（详见 PRD.md）
- 到达里程碑 → 停下 → 按 CHECKPOINT-REPORT.md 模板写汇报
- 等用户评审 → 更新 DECISIONS.md → 继续

### 4. 门控签名（实现 agent）
- 到达里程碑印 `[[CHECKPOINT]]` 停下；撞墙印 `[[NEED-RESEARCH]]`；需用户拍板印 `[[NEEDS-USER]]`（后两者都带推荐方案）

### 5. 文档同步
- 每次新增/修改功能，同步更新 README（中文 README.zh-CN.md）使用说明与本仓库相关文档

## 当前迭代上下文

- 迭代需求（needs/20260922 + 验收期追加 needs/20260925，PRD 已确认，**实现中**），4 个工作项：
  1. 终端优先打开（本机关注项一律 resume 进终端；GUI chat tab 冲突自动关闭；开不了才落 view + toast 说明；修 sessionId 兜底 bug；远程项保持 view）
  2. 关注项预设标记（4 个固定彩色标记，右键勾选，条目彩色圆点徽章，localStorage 持久化）
  3. 预览区全类型可选中复制（解禁 user-select）+ 代码块悬浮复制按钮（复用 decorateCodeBlocks）
  4. 文件浏览器新建/编辑入口显眼化（顶栏/预览区带文字按钮）+ 右键菜单补齐（文件=编辑/重命名/复制路径/Finder/删除，空白处=新建，预览区=编辑）+ 新 Rust 命令 `file_rename`（同目录、本地+远程）
- 上一轮 needs/20260910 的 9 项已全部落地并通过验收。
- 实现完成后**不要重新安装/重打包 app**，等用户验收。

## Verifying the running UI（来自上游）

当任务需要**查看或驱动运行中的 app**（截图 / 读真实 DOM / 点真实按钮 / 调真实 Tauri command）时，先读：

**[`.claude/skills/tauri-dev-mcp/SKILL.md`](.claude/skills/tauri-dev-mcp/SKILL.md)**

开工前读，不要等失败再读：直接 `npm run tauri dev` 启动的 dev 构建**不带** MCP bridge，所有 bridge 工具会连不上且日志无提示。该文件还覆盖 1420 端口冲突、窗口不在前台时截图过期、如何干净退出等问题。

