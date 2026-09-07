# Session Watch · 检查点清单

> 实现方式：**每完成一个 CP 跑 gate，通过后再进下一个**。  
> 设计详见 [`session-watch-design.md`](session-watch-design.md)

| CP | 名称 | Gate（必须通过） |
|----|------|-------------------|
| **CP0** | 核心模块 `sessionWatch.ts` | `npm run test:run -- test/sessionWatch.test.ts` |
| **CP1** | `WatchStatusBadge.vue` + 样式 | 组件可渲染 6 种状态；`npm run build` 无类型错误 |
| **CP2** | 事件订阅 + `App.vue` glue | listen 注册/卸载；`session:gone` 清理关注项 |
| **CP3** | `SidebarWatchList.vue` + Sidebar | 侧栏可见关注列表与状态 badge |
| **CP5** | i18n 四语言 | zh / en / ja / zh-TW keys 齐全 |
| **CP6** | GUI 内嵌 Chat 状态同步 | `chatSessions` watch → working/blocked/done/failed |
| **CP7** | opencode 支持（plugin 事件桥） | opencode plugin → turn-signals.jsonl → 复用现有链路 |
| **CP8** | 关注列表可点击跳转 | SidebarWatchList → App `openWatchSession`（跨 agent / host / 项目） |
| **CP9** | 关注列表可改名 | `renameWatchTitle` + 行内编辑，localStorage 持久化 |

## 进度

- [x] CP0 核心模块 + 单测
- [x] CP1 WatchStatusBadge + 样式
- [x] CP2 事件订阅 + App glue
- [x] CP3 侧栏关注列表
- [x] CP4 Sessions 关注入口
- [x] CP5 i18n
- [x] CP6 GUI 内嵌 Chat 状态同步
- [x] CP7 opencode plugin 事件桥
- [x] CP8 点击跳转
- [x] CP9 行内改名

## 验收记录（2026-08-28）

- 关注后初始状态按设计为 `idle`（原实现误设 `unknown`，已修）。
- 组件全部改用 `v-tooltip`（Cursor 审查项，原生 `title` 已移除）。
- SessionsView 新增 ⭐ 按钮使 `.icon-btn` 计数 +1，相关 3 条断言已同步。
- opencode 无 hook 配置，改走 plugin 事件桥：`src-tauri/src/opencode_watch_plugin.js`
  订阅 `session.status`（busy→started / idle→completed）、`session.idle`、`session.error`、
  `permission.updated`（blocked），把 JSON 行 append 到 turn-signals.jsonl，
  复用 Rust watcher + 前端 watch 全链路。`emit_turn_signal` 白名单已加 `opencode`。
- 全量 gate：`npm run test:run` **1028/1028 通过** + `npm run build` 无类型错误
  + `cargo test` **484 通过**（含新 opencode plugin 单测）。
- CP8/9：关注列表行改为可点击按钮（emit → App `openWatchSession`），
  行内改名改关注条目 `title`（localStorage，不碰会话源文件），新增 4 语 i18n。
  全量 gate 现为 **1029/1029** + build 无类型错误。
- CP10：关注列表点击改为**打开/聚焦终端**（`resumeHere` → `openOrFocusTui`），
  与列表 resume 同一入口，按 sessionPath 去重 —— 列表和关注列表共用同一终端，
  不会新开多个；行内新增 ✕ 取消关注（`removeWatch`）。**1030/1030** + build 通过。

## CP0 Gate

```bash
npm run test:run -- test/sessionWatch.test.ts
```

## 全量 Gate

```bash
npm run test:run && npm run build
```
