import { ref, watch, type WatchStopHandle } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type { Agent } from './types'
import { activeHostId } from './hostState'
import { chatSessions, type ChatSession } from './chatSessions'
import { sessionFileMtime } from './api'
import {
  normalizeSessionPath,
  sessionPathsEqual,
  type TerminalTurnEventState,
} from './tabStatus'

export type WatchStatus = 'working' | 'done' | 'blocked' | 'failed' | 'idle' | 'unknown'

// —— 关注项预设标记（2026-09-22）——
// 固定 4 个彩色标记，右键菜单勾选；id 存进 WatchedSession.marks（localStorage），
// 颜色与文案由前端常量 + i18n 提供，旧数据无 marks 字段自动兼容。
export type WatchMarkId = 'important' | 'active' | 'done' | 'paused'

export interface WatchMark {
  id: WatchMarkId
  color: string
}

export const WATCH_MARKS: readonly WatchMark[] = [
  { id: 'important', color: '#e5484d' },
  { id: 'active', color: '#3b82f6' },
  { id: 'done', color: '#30a46c' },
  { id: 'paused', color: '#8b8d98' },
]

export interface WatchedSession {
  id: string
  agent: Agent
  hostId: string | null
  path: string
  projectKey: string
  title: string
  sessionId?: string
  marks?: WatchMarkId[]
  createdAt: number
}

export interface WatchRuntime {
  status: WatchStatus
  updatedAt: number
  signalId?: string
}

export type WatchSessionInput = Omit<WatchedSession, 'id' | 'createdAt'>

type TerminalTurnEvent = {
  agent: Agent
  path: string
  state: TerminalTurnEventState
  source: 'hook'
  promptId?: string
  sessionId?: string
}

const STORAGE_KEY = 'sessionWatch:v1'
const ORDER_KEY = 'sessionWatch:order:v1'
export const MAX_WATCHED_SESSIONS = 20

export const watchedSessions = ref<WatchedSession[]>(loadWatchedSessions())
export const watchRuntime = ref<Record<string, WatchRuntime>>({})

// —— 显示顺序（关注列表拖拽排序）——
// watchOrder 是用户拖出来的显示顺序（id 数组，localStorage 持久化）。没拖过时为空，
// 渲染回落 createdAt 倒序；新关注项插到最前（与「最新在上」直觉一致）。
const watchOrder = ref<string[]>(loadWatchOrder())

function loadWatchOrder(): string[] {
  try {
    const raw = localStorage.getItem(ORDER_KEY)
    const parsed = raw ? JSON.parse(raw) : null
    return Array.isArray(parsed) ? parsed.filter((x) => typeof x === 'string') : []
  } catch {
    return []
  }
}

function persistWatchOrder() {
  try {
    localStorage.setItem(ORDER_KEY, JSON.stringify(watchOrder.value))
  } catch {
    /* 配额满 / 隐私模式：丢了只是下次回默认排序 */
  }
}

/** 拖拽排序落库：以拖拽后的完整 id 顺序为准。拖拽进行中的即时交换传 persist=false
 *  （每帧都写 localStorage 太浪费），松手时再以 persist=true 落一次。 */
export function reorderWatch(orderedIds: string[], persist = true) {
  watchOrder.value = orderedIds
  if (persist) persistWatchOrder()
}

/** 关注列表的显示顺序：自定义顺序优先，未登记的（旧数据）按 createdAt 倒序兜底。 */
export function watchDisplayOrder(items: WatchedSession[]): WatchedSession[] {
  const index = new Map(watchOrder.value.map((id, i) => [id, i]))
  return [...items].sort((a, b) => {
    const ia = index.get(a.id) ?? Number.MAX_SAFE_INTEGER
    const ib = index.get(b.id) ?? Number.MAX_SAFE_INTEGER
    return ia !== ib ? ia - ib : b.createdAt - a.createdAt
  })
}

/** 当前正在查看/打开的会话上下文（host + agent + path）。App.vue 在视图 / TUI / 主机 /
 *  agent 变化时更新；SidebarWatchList 据此高亮关注列表里正在查看的那一条。判定口径与
 *  `openWatchSession`（host + agent + session 路径）一致。 */
export interface WatchCurrentView {
  agent: Agent
  hostId: string | null
  path: string | null
  /** 无来源 transcript 的全新 GUI chat：只有 sessionId 可匹配。 */
  sessionId?: string
}

export const currentViewing = ref<WatchCurrentView | null>(null)

export function setCurrentViewing(view: WatchCurrentView | null) {
  currentViewing.value = view
}

/** 关注项是否就是当前正在查看的那个会话（与 watchId 口径一致）。 */
export function watchItemIsCurrent(item: WatchedSession): boolean {
  const view = currentViewing.value
  if (!view) return false
  if (view.agent !== item.agent || view.hostId !== item.hostId) return false
  if (view.path && sessionPathsEqual(view.path, item.path)) return true
  if (view.sessionId && item.sessionId && view.sessionId === item.sessionId) return true
  return false
}

let listenerTeardown: (() => void) | null = null

type TaskSnapshot = {
  agent: Agent
  path: string
  state: TerminalTurnEventState
  updatedAt: number
}

export function watchId(agent: Agent, hostId: string | null, path: string): string {
  return `${agent}\0${hostId ?? 'local'}\0${normalizeSessionPath(path)}`
}

export function turnEventToWatchStatus(state: TerminalTurnEventState): WatchStatus {
  if (state === 'started') return 'working'
  if (state === 'completed') return 'done'
  if (state === 'blocked') return 'blocked'
  return 'failed'
}

export function applyWatchTurnSignal(
  runtime: WatchRuntime,
  state: TerminalTurnEventState,
  signalId?: string,
): WatchRuntime {
  const next: WatchRuntime = { ...runtime, updatedAt: Date.now() }
  if (signalId) {
    if (state === 'started') next.signalId = signalId
    else if (next.signalId && next.signalId !== signalId) return runtime
    else next.signalId = signalId
  }
  next.status = turnEventToWatchStatus(state)
  return next
}

function loadWatchedSessions(): WatchedSession[] {
  try {
    const raw = localStorage.getItem(STORAGE_KEY)
    if (!raw) return []
    const parsed = JSON.parse(raw) as WatchedSession[]
    return Array.isArray(parsed) ? parsed : []
  } catch {
    return []
  }
}

function persistWatchedSessions() {
  localStorage.setItem(STORAGE_KEY, JSON.stringify(watchedSessions.value))
}

function setRuntime(id: string, runtime: WatchRuntime) {
  watchRuntime.value = { ...watchRuntime.value, [id]: runtime }
}

function removeRuntime(id: string) {
  fallbackWorking.delete(id)
  if (!(id in watchRuntime.value)) return
  const next = { ...watchRuntime.value }
  delete next[id]
  watchRuntime.value = next
}

function ensureRuntime(id: string): WatchRuntime {
  return watchRuntime.value[id] ?? { status: 'unknown', updatedAt: Date.now() }
}

export function findWatchByPath(agent: Agent, path: string): WatchedSession | undefined {
  return watchedSessions.value.find(
    (item) =>
      item.agent === agent
      && item.hostId === null
      && sessionPathsEqual(item.path, path),
  )
}

export function isWatched(agent: Agent, path: string, hostId: string | null = activeHostId.value): boolean {
  return watchedSessions.value.some(
    (item) =>
      item.agent === agent
      && item.hostId === hostId
      && sessionPathsEqual(item.path, path),
  )
}

export function watchStatus(
  agent: Agent,
  path: string,
  hostId: string | null = activeHostId.value,
): WatchStatus {
  const id = watchId(agent, hostId, path)
  if (!watchedSessions.value.some((item) => item.id === id)) return 'idle'
  return watchRuntime.value[id]?.status ?? 'unknown'
}

export type ToggleWatchResult = 'added' | 'removed' | 'limit'

export function toggleWatch(input: WatchSessionInput): ToggleWatchResult {
  const id = watchId(input.agent, input.hostId, input.path)
  const index = watchedSessions.value.findIndex((item) => item.id === id)
  if (index >= 0) {
    watchedSessions.value = watchedSessions.value.filter((item) => item.id !== id)
    removeRuntime(id)
    persistWatchedSessions()
    return 'removed'
  }
  if (watchedSessions.value.length >= MAX_WATCHED_SESSIONS) return 'limit'
  watchedSessions.value = [
    ...watchedSessions.value,
    { ...input, id, createdAt: Date.now() },
  ]
  setRuntime(id, { status: 'idle', updatedAt: Date.now() })
  persistWatchedSessions()
  // 新关注项排到最前（与「最新在上」的默认排序一致），保持 order 数组与集合同步。
  watchOrder.value = [id, ...watchOrder.value.filter((x) => x !== id)]
  persistWatchOrder()
  void refreshWatchStatuses()
  return 'added'
}

export function removeWatchByPath(path: string) {
  const normalized = normalizeSessionPath(path)
  const removed = watchedSessions.value.filter(
    (item) => normalizeSessionPath(item.path) === normalized,
  )
  if (!removed.length) return
  watchedSessions.value = watchedSessions.value.filter(
    (item) => normalizeSessionPath(item.path) !== normalized,
  )
  const nextRuntime = { ...watchRuntime.value }
  for (const item of removed) delete nextRuntime[item.id]
  watchRuntime.value = nextRuntime
  const removedIds = new Set(removed.map((item) => item.id))
  watchOrder.value = watchOrder.value.filter((id) => !removedIds.has(id))
  persistWatchOrder()
  persistWatchedSessions()
}

/** 重命名关注条目（只改关注列表内的 title，不碰会话源文件）。空名/未变化返回 false。 */
export function renameWatchTitle(id: string, title: string): boolean {
  const name = title.trim()
  if (!name) return false
  const index = watchedSessions.value.findIndex((item) => item.id === id)
  if (index < 0 || watchedSessions.value[index].title === name) return false
  const next = [...watchedSessions.value]
  next[index] = { ...next[index], title: name }
  watchedSessions.value = next
  persistWatchedSessions()
  return true
}

/** 切换关注条目的预设标记（有则去掉、无则加上）。不存在则忽略。 */
export function toggleWatchMark(id: string, mark: WatchMarkId) {
  const index = watchedSessions.value.findIndex((item) => item.id === id)
  if (index < 0) return
  const current = watchedSessions.value[index].marks ?? []
  const nextMarks = current.includes(mark)
    ? current.filter((m) => m !== mark)
    : [...current, mark]
  const next = [...watchedSessions.value]
  next[index] = { ...next[index], marks: nextMarks.length ? nextMarks : undefined }
  watchedSessions.value = next
  persistWatchedSessions()
}

/** 按 id 取消关注（关注列表行内取消用）。不存在则忽略。 */
export function removeWatch(id: string) {
  if (!watchedSessions.value.some((item) => item.id === id)) return
  watchedSessions.value = watchedSessions.value.filter((item) => item.id !== id)
  removeRuntime(id)
  watchOrder.value = watchOrder.value.filter((x) => x !== id)
  persistWatchOrder()
  persistWatchedSessions()
}

function handleTurnEvent(payload: TerminalTurnEvent) {
  if (!payload.path || payload.source !== 'hook') return
  const watch = findWatchByPath(payload.agent, payload.path)
  if (!watch) return
  // hook 信号是权威状态：清掉文件活动兜底标记，避免兜底再把它拉回 working。
  fallbackWorking.delete(watch.id)
  const signalId = payload.promptId ?? payload.sessionId
  setRuntime(
    watch.id,
    applyWatchTurnSignal(ensureRuntime(watch.id), payload.state, signalId),
  )
}

export function syncTaskSnapshot(tasks: TaskSnapshot[]) {
  for (const task of tasks) {
    const item = findWatchByPath(task.agent, task.path)
    if (!item) continue
    const current = ensureRuntime(item.id)
    if (current.updatedAt > task.updatedAt) continue
    setRuntime(item.id, {
      status: turnEventToWatchStatus(task.state),
      updatedAt: task.updatedAt,
      signalId: current.signalId,
    })
  }
}

export function chatSessionWatchStatus(session: ChatSession): WatchStatus | null {
  if (session.pendingPermissions.length || session.pendingQuestions.length) return 'blocked'
  if (session.turnState === 'running') return 'working'
  if (session.lastTurnOutcome === 'failed' || session.status === 'error') return 'failed'
  if (session.lastTurnOutcome === 'completed') return 'done'
  return null
}

function syncChatSessions() {
  for (const session of chatSessions.value) {
    if (!session.sessionId) continue
    const item = watchedSessions.value.find(
      (watchItem) =>
        watchItem.hostId === null
        && watchItem.agent === session.agent
        && watchItem.sessionId === session.sessionId,
    )
    if (!item) continue
    // GUI chat 状态也是权威：清兜底标记。
    fallbackWorking.delete(item.id)
    const status = chatSessionWatchStatus(session)
    if (!status) continue
    setRuntime(item.id, {
      status,
      updatedAt: Date.now(),
      signalId: String(session.turnStartedAt),
    })
  }
}

export async function refreshWatchStatuses() {
  try {
    syncTaskSnapshot(await invoke<TaskSnapshot[]>('desktop_pet_tasks'))
  } catch {
    // Web preview/tests have no Tauri bridge; live events can still update state.
  }
  syncChatSessions()
}

// ==================== 文件活动兜底 ====================
//
// 痛点：关注一个正在跑的会话，状态一直显示「空闲」。根因是 hook 信号不可靠 ——
// 会话启动早于 app 装 hook、turn 开始早于关注动作、或远程主机根本没有 hook。
// 兜底：turn hook / GUI chat 状态是**权威**（working/done/blocked/failed 不覆盖）；
// 当权威状态缺失（unknown/idle）时，用「transcript 近期有写入」推断 working；
// 写入停止后回落 idle。opencode 这类库型源由后端查 session.time_updated。
const FILE_ACTIVITY_WINDOW_MS = 15_000
const FILE_ACTIVITY_POLL_MS = 5_000
/** 当前由文件活动兜底置为 working 的关注项（回落 idle / 被 hook 信号接管时移除）。 */
const fallbackWorking = new Set<string>()
let pollTimer: ReturnType<typeof setInterval> | null = null
let polling = false

/** 兜底单步：按文件活动时间更新一个关注项的状态（导出供测试）。
 *  `mtimeMs` = 会话数据源最近活动时间（0 = 未知/不可达，如 ssh 闪断 —— 不动状态）。 */
export function applyWatchFileActivity(id: string, mtimeMs: number, now = Date.now()) {
  if (mtimeMs === 0) return
  const fresh = now - mtimeMs <= FILE_ACTIVITY_WINDOW_MS
  const status = watchRuntime.value[id]?.status
  if (fresh) {
    // hook 权威的 working 不动；其余（idle / unknown / 过期的 done/failed/blocked）
    // 都被「近期有写入 = 正在跑」覆盖 —— hook 下一次发信号会重新接管。
    if (status === 'working') return
    fallbackWorking.add(id)
    setRuntime(id, { status: 'working', updatedAt: now, signalId: watchRuntime.value[id]?.signalId })
    return
  }
  // 没有近期写入：只回落「兜底自己置的 working」；hook 权威状态一律不下调。
  if (fallbackWorking.has(id) && status === 'working') {
    setRuntime(id, { status: 'idle', updatedAt: now, signalId: watchRuntime.value[id]?.signalId })
  }
  fallbackWorking.delete(id)
}

async function pollWatchFileActivity() {
  if (polling || !watchedSessions.value.length) return
  polling = true
  try {
    const results = await Promise.all(
      watchedSessions.value.map(async (item) => {
        try {
          // 按关注项自己的 host 查询（可以不是当前激活主机）。
          const mtime = await sessionFileMtime(item.agent, item.path, item.hostId)
          return { id: item.id, mtime }
        } catch {
          return { id: item.id, mtime: 0 }
        }
      }),
    )
    for (const { id, mtime } of results) applyWatchFileActivity(id, mtime)
  } finally {
    polling = false
  }
}

export async function installSessionWatchListeners(): Promise<() => void> {
  listenerTeardown?.()
  const unlisteners: UnlistenFn[] = []
  let stopChatWatch: WatchStopHandle | null = null
  unlisteners.push(
    await listen<TerminalTurnEvent>('terminal-turn://state', (event) => {
      handleTurnEvent(event.payload)
    }),
  )
  unlisteners.push(
    await listen<{ path: string }>('session:gone', (event) => {
      removeWatchByPath(event.payload.path)
    }),
  )
  stopChatWatch = watch(
    () => chatSessions.value.map((session) => ({
      sessionId: session.sessionId,
      turnState: session.turnState,
      turnStartedAt: session.turnStartedAt,
      lastTurnOutcome: session.lastTurnOutcome,
      status: session.status,
      pendingPermissions: session.pendingPermissions.length,
      pendingQuestions: session.pendingQuestions.length,
    })),
    syncChatSessions,
    { deep: true },
  )
  await refreshWatchStatuses()
  void pollWatchFileActivity()
  if (pollTimer == null) {
    pollTimer = setInterval(() => { void pollWatchFileActivity() }, FILE_ACTIVITY_POLL_MS)
  }
  const teardown = () => {
    for (const unlisten of unlisteners) unlisten()
    stopChatWatch?.()
    stopChatWatch = null
    if (pollTimer != null) {
      clearInterval(pollTimer)
      pollTimer = null
    }
    listenerTeardown = null
  }
  listenerTeardown = teardown
  return teardown
}

/** 测试 / 热重载复位 */
export function resetSessionWatchForTests() {
  listenerTeardown?.()
  listenerTeardown = null
  if (pollTimer != null) {
    clearInterval(pollTimer)
    pollTimer = null
  }
  fallbackWorking.clear()
  polling = false
  watchedSessions.value = []
  watchRuntime.value = {}
  watchOrder.value = []
  localStorage.removeItem(STORAGE_KEY)
  localStorage.removeItem(ORDER_KEY)
}

export function restoreSessionWatchFromStorageForTests(items: WatchedSession[]) {
  watchedSessions.value = items
  persistWatchedSessions()
}
