# 架构瘦身与体验闭环知识沉淀（002-arch-and-ux-loop）

## 1. Fork 与上游合并冲突治理原则
- **不要大改上游主干文件（`src/App.vue` / `src/style.css`）的既有函数位置与选择器顺序**：大搬家会让 git 三方合并失去锚点，反而制造整文件冲突。
- **Fork 专属新增逻辑一律落独立文件**：
  - 样式进 `src/styles/fork.css`（由 `src/main.ts` 引入）
  - 关注打开与当前会话投影进 `src/useWatchOpen.ts`
  - `App.vue` 只保留极薄的调用胶水。

## 2. 远程 SSH 批量状态轮询（`batch_session_file_mtime`）
- 关注列表最多 20 条，若含多条远程会话，原先每 5 秒 `Promise.all` 逐条调 `session_file_mtime` 会拉起 N 个 `ssh` 子进程。
- 改为 `batch_session_file_mtime(items)` 后：
  - 本地项直接走各 agent 的 `SessionSource::session_activity_mtime`。
  - 远程项按 `host` 分组：同一主机上的文件型会话拼成 1 条 `stat` 循环脚本（输出 `<idx>\t<mtime_sec>`），`opencode` 会话拼成 1 条 `SELECT id, time_updated FROM session WHERE id IN (...)`，单台远程主机每轮最多 1~2 次 SSH 往返。

## 3. 通用文件回收站的本地 + 远程对称设计
- 本地 `trash::soft_delete_file_in` 与远程 `remote::remote_file_soft_delete` 统一写 `.meta` 旁车文件（`agent: "file"`, `storageKind: "file"`, `originalPath`, `projectLabel`, `deletedAt`, `isDirectory`）。
- 远程写 `.meta` 用 base64 编码后在远端解码落盘，彻底规避包含空格、引号或非 ASCII 路径的 shell 转义问题。
- 永久删除通用目录时需以 `data_path.is_dir()` 优先判定为 `SessionStorageKind::Directory`，不能仅信 `storageKind: "file"`。
