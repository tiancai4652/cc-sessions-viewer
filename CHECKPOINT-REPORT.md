# 检查点汇报

- 日期：2026-09-07
- 里程碑：修复「本机新开文件夹 + 终端 AI，列表刷新无条目、无法关注」bug，全部验证通过
- 状态：⏸ 待用户验收（不重打包，用户自行重启 app 验证）

## 根因（实证）

- 用户场景实锤：`~/.claude/projects` 8/11 后无新目录、codex 9 月无 rollout，而 `~/.local/share/opencode/opencode.db` 当天 16:02 仍在写 → 新会话来自 **opencode**。
- 库内证据：新目录 `/Users/rose/zhangran/CC/vedio-txt` 的会话 `project_id='global'`（对照组：有 `.git` 的目录当天正常建了 project 行）。
- 结论：**opencode 只为 git 仓库建 project 行，非 git 目录启动的会话全部挂在 `global` 项目（worktree="/"）下**，真实目录只存在 `session.directory`。app 按 project 表列项目 → 新文件夹永远不出现。

## 修了什么

方案：`global` 会话按 `directory` 拆成伪项目（dirName=`global:<目录>`，displayPath=真实目录）。

- [x] 新文件夹出现在侧栏 → 可点开、可关注（书签按 displayPath 匹配，天然兼容）
- [x] 真实项目「收养」同目录的 global 会话（目录后来 git init 的场景），避免同路径双条目、计数与列表 total 一致
- [x] `global` 大杂烩行（"/"）隐藏；空 directory 会话归入 "(unknown directory)"
- [x] 远程主机 opencode 同步修复（host_source.rs + remote_search），共用同一 SQL 语义
- [x] 前端零改动（dirName 本就 opaque，`bookmark:`/`worktree:` 前缀已有先例）

### 变更文件清单

| 文件 | 改动 |
|---|---|
| `src-tauri/src/agents/opencode.rs` | `GLOBAL_PROJECT_ID`/`GLOBAL_DIR_PREFIX`/`global_dir_of`；`list_projects_impl` 改用带别名与收养计数的共用 SQL + `append_global_dir_projects` 拆分 + 隐藏 global 行；`list_sessions_impl`/`stats_sessions_impl` 统一「伪项目过滤 + 真实项目收养」查询形态；新增 4 个单测 |
| `src-tauri/src/remote/host_source.rs` | `opencode_list_projects` 同步拆分/隐藏/别名取值；`opencode_list_sessions` 同步收养语义 |
| `src-tauri/src/remote/mod.rs` | `remote_search` opencode 分支同步收养语义 |
| `DECISIONS.md` | 决策记录（背景/选项/推荐/结果） |

## 验证

- `cargo test --lib`：487 passed（含新增 4 个 opencode 单测）
- `npm run test:run`：1030 passed（82 文件）
- `npm run build`（vue-tsc + vite）：✓
- 未重打包 app（遵守验收约定）

## 需要你验收的（≤3 条，每条带推荐）

1. **验收方式**：重启 app（dev 模式 `npm run tauri:dev` 或已装 app 需重新 `tauri build`，推荐先用 dev 验证）。打开 `vedio-txt` 目录确认：侧栏 opencode 下出现该文件夹条目、会话可见、可关注。
2. **`global` 行不再单独显示**：原先 "/" 项目（42 条混杂会话）改为按目录拆分逐个显示。推荐：拆分展示更可用，确认即可。
3. **远程主机 opencode 行为同步变化**：远程非 git 目录的会话同样按目录显示。推荐：与本地一致，确认即可。

## 风险 / 卡点

- 极老版本 opencode（若 `global` 项目 id 不同）拆分会失效——目前库内实测 id 恒为 `global`，风险低。
- opencode 上游消息存储迁移（空 `session_message` 新表）不影响本改动（未触碰消息读取路径）。
