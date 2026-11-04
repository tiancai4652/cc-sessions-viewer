import type { Agent, ProjectInfo, SessionMeta } from './types'
import type { WatchCurrentView, WatchedSession } from './sessionWatch'
import { shortName } from './format'

export interface ActiveTuiTabLike {
  agent: Agent
  sessionPath?: string | null
  isShell?: boolean
}

export interface ActiveViewTabLike {
  uiId: number
  type: string
  agent: Agent
  session?: { path?: string | null } | null
  sourceSession?: { path?: string | null } | null
  chatSession?: { sessionId?: string | null } | null
}

/**
 * 计算当前正在查看的会话标识（供关注列表高亮）。
 * 优先级：聚焦 pane 的 TUI tab > view tab（session 只读 / chat GUI）。
 */
export function resolveCurrentViewingTarget(
  hostId: string | null,
  tuiTab: ActiveTuiTabLike | null | undefined,
  viewTab: ActiveViewTabLike | null | undefined,
): WatchCurrentView | null {
  if (tuiTab && tuiTab.sessionPath && !tuiTab.isShell) {
    return { agent: tuiTab.agent, hostId, path: tuiTab.sessionPath }
  }
  if (viewTab) {
    if (viewTab.type === 'session' && viewTab.session?.path) {
      return { agent: viewTab.agent, hostId, path: viewTab.session.path }
    }
    if (viewTab.type === 'chat') {
      if (viewTab.sourceSession?.path) {
        return { agent: viewTab.agent, hostId, path: viewTab.sourceSession.path }
      }
      if (viewTab.chatSession?.sessionId) {
        return {
          agent: viewTab.agent,
          hostId,
          path: null,
          sessionId: viewTab.chatSession.sessionId,
        }
      }
      return null
    }
  }
  return null
}

/**
 * 从项目列表中匹配关注项对应的 projectKey 与 cwd。
 */
export function matchWatchProject(
  item: Pick<WatchedSession, 'projectKey' | 'path'>,
  listed: ProjectInfo[],
): { projectKey: string; cwd: string } {
  let projectKey = item.projectKey || ''
  let cwd = ''
  const norm = (s: string) => s.replace(/\\/g, '/').replace(/\/+$/, '')
  const byKey = projectKey ? listed.find((p) => p.dirName === projectKey) : undefined
  const byPath = listed.find((p) => norm(p.displayPath) === norm(item.path))
  const project = byKey ?? byPath
  if (byKey && !byPath) {
    projectKey = byKey.dirName
    cwd = byKey.displayPath
  } else if (project) {
    projectKey = project.dirName
    cwd = project.displayPath
  }
  return { projectKey, cwd }
}

/**
 * 构造关注项打开所需的最小 SessionMeta。
 */
export function buildWatchSessionMeta(item: WatchedSession, cwd: string): SessionMeta {
  return {
    id: item.sessionId ?? '',
    fileName: shortName(item.path),
    path: item.path,
    title: item.title || shortName(item.path),
    cwd: cwd || undefined,
    modified: 0,
    size: 0,
    messageCount: 0,
    codexAppListRank: null,
    codexAppListScanned: 0,
    codexAppFirstPageSize: 0,
    codexAppFirstPagePosition: 0,
    codexInternal: false,
    codexArchived: false,
  }
}

/**
 * 找出持有同会话后端独占锁的 GUI chat tab uiId 列表。
 */
export function findConflictingGuiChatTabs(
  tabs: ActiveViewTabLike[],
  item: Pick<WatchedSession, 'sessionId' | 'path'>,
): number[] {
  return tabs
    .filter(
      (t) =>
        !!t.chatSession &&
        (t.chatSession.sessionId === item.sessionId ||
          t.sourceSession?.path === item.path ||
          t.session?.path === item.path),
    )
    .map((t) => t.uiId)
}
