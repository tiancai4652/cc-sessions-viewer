# 会话关注 · 状态展示设计方案（精简版）

> 日期：2026-08-28（修订）  
> 场景：关注若干会话，切到别的会话干活；在 App 内**随时看到**这些会话是在跑、跑完了、还是等你决策。  
> **不做：** 系统通知、横幅、点击跳转。只做**状态展示**。  
> 约束：fork 友好 —— 新模块为主，热区薄 glue。

---

## 1. 目标

### 用户故事

1. 给会话 A 点「关注」。
2. 切到 B 继续工作。
3. 在侧栏 / 会话列表里看到 A 的状态：**执行中** → **已完成** / **待决策** / **失败**。

### 成功标准

- 关注列表内状态与 hook 信号一致（已装 Turn hooks 时，延迟 <3s）。
- 切走会话后状态仍更新，不依赖「该会话 tab 是否还开着」。
- 纯前端 V1 可落地（监听已有事件），**零后端改动**。

---

## 2. 状态定义（与现有 tab 对齐）

复用 `tabStatus.ts` 的语义，UI 上翻译成用户看得懂的中文：

| 内部 `WatchStatus` | 展示文案 | 样式建议 |
|--------------------|----------|----------|
| `working` | 执行中 | 蓝色 pulse 点 |
| `blocked` | 待决策 | 橙色 |
| `done` | 已完成 | 绿色 |
| `failed` | 失败 | 红色 |
| `idle` | 空闲 | 灰色（未开始或很久没动） |
| `unknown` | 未知 | 灰色虚线（hook 未装且无 tab） |

状态转换（与 `applyTurnSignal` 一致）：

```text
hook started      → working
hook completed    → done
hook blocked      → blocked
hook failed       → failed
（新一轮 started）→ working（覆盖 done）
```

---

## 3. 数据模型

### 3.1 关注列表（持久化）

```ts
interface WatchedSession {
  id: string                    // `${agent}\0${hostId ?? 'local'}\0${normalizePath(path)}`
  agent: Agent
  hostId: string | null
  path: string
  projectKey: string
  title: string
  createdAt: number
}

// localStorage: sessionWatch:v1
```

### 3.2 运行态（内存，不持久化）

```ts
interface WatchRuntime {
  status: WatchStatus
  updatedAt: number
  signalId?: string             // hook promptId，防 Grok 乱序
}

// Map<watchId, WatchRuntime>  — reactive ref in sessionWatch.ts
```

**不需要** `acknowledged`、`muted`、通知队列 —— 状态一直展示，直到下一次 `started` 或用户取消关注。

---

## 4. 信号来源（仅前端订阅）

### 4.1 终端 / 外部 CLI — `terminal-turn://state`

已有全局事件，`App.vue` 已在听；**改为**在 `sessionWatch.ts` 里统一处理：

```ts
listen<TerminalTurnEvent>('terminal-turn://state', (e) => {
  const watch = findWatchByPath(e.payload.agent, e.payload.path)
  if (!watch) return
  applyWatchSignal(watch.id, e.payload.state, e.payload.promptId)
})
```

`applyWatchSignal` 逻辑直接复用 `tabStatus.applyTurnSignal` 的状态映射（可抽一个纯函数 `turnEventToWatchStatus`）。

### 4.2 GUI 内嵌 Chat

对「从 GUI chat 关注」的会话，额外订阅：

| 事件 / 字段 | 状态 |
|-------------|------|
| `chatSession.turnState === 'running'` | `working` |
| `pendingPermissions` / `pendingQuestions` 非空 | `blocked` |
| `lastTurnOutcome === 'completed'` 且 idle | `done` |
| `lastTurnOutcome === 'failed'` | `failed` |

实现：在 `sessionWatch.ts` 暴露 `syncChatSessionStatus(path, session)`，由 `chatSessions.ts` 状态变更时调用（或通过 `watchEffect` 扫已关注的 chat path）。**不必改 Rust。**

### 4.3 可选兜底（V2，非必须）

Hook 未装时显示 `unknown`，设置页提示安装 Turn hooks。  
**不做** JSONL 后台 poll —— 你当前需求只要状态展示，hook 足够；poll 增加 merge 面和后端复杂度。

---

## 5. UI 设计（只做展示）

### 5.1 方案 A — 侧栏「关注」分组（推荐）

在 `Sidebar.vue` 增加可折叠区块（类似主机分组），**或**独立组件 `SidebarWatchList.vue` 由 Sidebar import：

```
▼ 关注 (3)
  ● fix-auth        执行中
  ✓ refactor-api    已完成
  ! deploy-script   待决策
```

- 每行：`WatchStatusBadge` + 标题（truncate）
- **整行可点击**走现有打开会话逻辑（可选，非必须；你若完全不要跳转，行不可点，仅展示）
- 空态：「暂无关注会话」

### 5.2 方案 B — Sessions 列表行内 badge

已关注的会话在 `SessionsView` 行尾加 `WatchStatusBadge`。  
切到别的项目时看不到 —— **不如方案 A 直观**，可作为补充。

### 5.3 关注 / 取消入口

| 位置 | 操作 |
|------|------|
| Sessions 列表 ··· 菜单 | 关注 / 取消关注 |
| Chat 顶栏（可选） | ⭐  toggle |

关注后默认状态 `idle` 或 `unknown`；收到第一个 `started` 变 `working`。

### 5.4 状态组件 `WatchStatusBadge.vue`

```vue
<span class="watch-badge" :class="'watch-badge--' + status">
  {{ t(`watch.status.${status}`) }}
</span>
```

样式跟 `TerminalStrip` 里 `term-tab-status-*` 保持一致（复用 CSS token），视觉统一。

---

## 6. 模块划分（fork 友好）

```text
src/
  sessionWatch.ts           # 关注 CRUD、runtime Map、installListeners、applySignal
  components/
    WatchStatusBadge.vue
    SidebarWatchList.vue      # 侧栏列表，Sidebar 里 import 一行
test/
  sessionWatch.test.ts

App.vue                     # onMounted: installSessionWatchListeners()  一行
Sidebar.vue                 # <SidebarWatchList />  一行
SessionsView.vue            # 菜单项 + 行内 badge（可选）  各几行
```

**不需要：** `sessionWatchNotify.ts`、`WatchAttentionBanner`、Rust 新 command。

---

## 7. 核心 API（`sessionWatch.ts`）

```ts
export const watchedSessions = ref<WatchedSession[]>([])
export const watchRuntime = ref<Map<string, WatchRuntime>>(new Map())

export function isWatched(agent: Agent, path: string): boolean
export function toggleWatch(meta: Omit<WatchedSession, 'id' | 'createdAt'>): void
export function watchStatus(agent: Agent, path: string): WatchStatus
export function installSessionWatchListeners(): Promise<() => void>
```

Sidebar / SessionsView 只读 `watchStatus()`，不碰事件细节。

---

## 8. 与现有代码关系

| 现有 | 关系 |
|------|------|
| `tabStatus.ts` | 映射逻辑可复用；tab 关着也能靠 `rememberPendingTurnState` 思路，但关注列表独立维护 runtime |
| `terminal-turn://state` | 唯一终端信号源 |
| `installTerminalTurnListeners` in App.vue | 可保留 tab 更新；watch 模块并行监听同一事件（多 listener 无妨） |
| Turn hooks 设置 | 侧栏空态 / unknown 时提示去 Settings 安装 |
| Desktop Pet | 无关，不耦合 |

---

## 9. V1 交付清单

- [ ] `sessionWatch.ts` + 单测（CRUD、signal → status）
- [ ] `WatchStatusBadge.vue`
- [ ] `SidebarWatchList.vue`
- [ ] Sessions 列表 ··· → 关注/取消
- [ ] `installSessionWatchListeners()`，`App.vue` 一行
- [ ] i18n：`watch.status.*`、`watch.action.*`、`watch.sidebar.title`
- [ ] Hook 未装：`unknown` + 设置页链接文案

**预估改动：** 4 个新文件 + 3 个热区各 ≤10 行。

---

## 10. 边界

| 场景 | 处理 |
|------|------|
| 取消关注 | 删持久化 + 删 runtime |
| 会话文件删除 | `session:gone` 时从关注列表移除 |
| 远程 host | `id` 含 `hostId`；V1 若 remote 已有 hook 信号则自动支持 |
| 上限 | 20 条，超出 toast |
| 用户不装 hook | 终端会话长期 `unknown`，GUI chat 仍准确 |

---

## 12. 检查点驱动实现

按 [`session-watch-checkpoints.md`](session-watch-checkpoints.md) 顺序交付；**每 CP 通过 gate 再进下一 CP**。

| CP | 交付物 | Gate |
|----|--------|------|
| CP0 | `sessionWatch.ts` + 单测 | `npm run test:run -- test/sessionWatch.test.ts` |
| CP1 | `WatchStatusBadge.vue` + CSS | typecheck |
| CP2 | `installSessionWatchListeners` + `App.vue` | 事件注册/卸载 |
| CP3 | `SidebarWatchList.vue` + Sidebar | 侧栏可见列表 |
| CP4 | Sessions ⭐ 入口 + 行内 badge | 可 toggle |
| CP5 | i18n 四语言 | keys 齐全 |

全量 gate：`npm run test:run && npm run build`

---

## 13. 一句话

> **关注 = localStorage 名单 + 听 `terminal-turn://state` 更新 Map + 侧栏展示 badge**；  
> 无通知、无跳转、无后端，是 merge 成本最低的 fork 功能之一。
