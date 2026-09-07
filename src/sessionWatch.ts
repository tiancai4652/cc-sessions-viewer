import { ref, watch, type WatchStopHandle } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type { Agent } from './types'
import { activeHostId } from './hostState'
import { chatSessions, type ChatSession } from './chatSessions'
import {
  normalizeSessionPath,
  sessionPathsEqual,
  type TerminalTurnEventState,
} from './tabStatus'

export type WatchStatus = 'working' | 'done' | 'blocked' | 'failed' | 'idle' | 'unknown'

export interface WatchedSession {
  id: string
  agent: Agent
  hostId: string | null
  path: string
  projectKey: string
  title: string
  sessionId?: string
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
export const MAX_WATCHED_SESSIONS = 20

export const watchedSessions = ref<WatchedSession[]>(loadWatchedSessions())
export const watchRuntime = ref<Record<string, WatchRuntime>>({})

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

/** 按 id 取消关注（关注列表行内取消用）。不存在则忽略。 */
export function removeWatch(id: string) {
  if (!watchedSessions.value.some((item) => item.id === id)) return
  watchedSessions.value = watchedSessions.value.filter((item) => item.id !== id)
  removeRuntime(id)
  persistWatchedSessions()
}

function handleTurnEvent(payload: TerminalTurnEvent) {
  if (!payload.path || payload.source !== 'hook') return
  const watch = findWatchByPath(payload.agent, payload.path)
  if (!watch) return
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
  const teardown = () => {
    for (const unlisten of unlisteners) unlisten()
    stopChatWatch?.()
    stopChatWatch = null
    listenerTeardown = null
  }
  listenerTeardown = teardown
  return teardown
}

/** 测试 / 热重载复位 */
export function resetSessionWatchForTests() {
  listenerTeardown?.()
  listenerTeardown = null
  watchedSessions.value = []
  watchRuntime.value = {}
  localStorage.removeItem(STORAGE_KEY)
}

export function restoreSessionWatchFromStorageForTests(items: WatchedSession[]) {
  watchedSessions.value = items
  persistWatchedSessions()
}
