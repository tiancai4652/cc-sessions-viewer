import { beforeEach, describe, expect, it } from 'vitest'
import {
  applyWatchFileActivity,
  applyWatchTurnSignal,
  chatSessionWatchStatus,
  findWatchByPath,
  isWatched,
  removeWatch,
  renameWatchTitle,
  resetSessionWatchForTests,
  restoreSessionWatchFromStorageForTests,
  toggleWatch,
  toggleWatchMark,
  turnEventToWatchStatus,
  watchId,
  watchRuntime,
  watchStatus,
  watchedSessions,
} from '../src/sessionWatch'
import type { ChatSession } from '../src/chatSessions'

describe('sessionWatch', () => {
  beforeEach(() => {
    resetSessionWatchForTests()
  })

  it('maps turn hook events to watch statuses', () => {
    expect(turnEventToWatchStatus('started')).toBe('working')
    expect(turnEventToWatchStatus('completed')).toBe('done')
    expect(turnEventToWatchStatus('blocked')).toBe('blocked')
    expect(turnEventToWatchStatus('failed')).toBe('failed')
  })

  it('ignores stale hook completions for a different prompt id', () => {
    const runtime = applyWatchTurnSignal(
      { status: 'working', updatedAt: 1, signalId: 'p-new' },
      'completed',
      'p-old',
    )
    expect(runtime.status).toBe('working')
    expect(runtime.signalId).toBe('p-new')
  })

  it('persists watched sessions and toggles membership', () => {
    const result = toggleWatch({
      agent: 'codex',
      hostId: null,
      path: '/tmp/a.jsonl',
      projectKey: 'proj-a',
      title: 'Fix auth',
    })
    expect(result).toBe('added')
    expect(watchedSessions.value).toHaveLength(1)
    expect(isWatched('codex', '/tmp/a.jsonl')).toBe(true)
    expect(watchStatus('codex', '/tmp/a.jsonl')).toBe('idle')

    expect(toggleWatch({
      agent: 'codex',
      hostId: null,
      path: '/tmp/a.jsonl',
      projectKey: 'proj-a',
      title: 'Fix auth',
    })).toBe('removed')
    expect(watchedSessions.value).toHaveLength(0)
  })

  it('matches paths across Windows verbatim prefixes', () => {
    toggleWatch({
      agent: 'claude',
      hostId: null,
      path: 'C:\\Users\\me\\session.jsonl',
      projectKey: 'proj',
      title: 'One',
    })
    expect(isWatched('claude', '\\\\?\\C:\\Users\\me\\session.jsonl')).toBe(true)
    expect(findWatchByPath('claude', '\\\\?\\C:\\Users\\me\\session.jsonl')?.title).toBe('One')
  })

  it('stores runtime updates keyed by watch id', () => {
    toggleWatch({
      agent: 'codex',
      hostId: null,
      path: '/tmp/run.jsonl',
      projectKey: 'proj',
      title: 'Run',
    })
    const id = watchId('codex', null, '/tmp/run.jsonl')
    watchRuntime.value = {
      [id]: applyWatchTurnSignal({ status: 'idle', updatedAt: 0 }, 'started', 'p1'),
    }
    expect(watchStatus('codex', '/tmp/run.jsonl')).toBe('working')
  })

  it('reloads persisted watch list', () => {
    restoreSessionWatchFromStorageForTests([
      {
        id: watchId('grok', 'host-1', '/remote/s.jsonl'),
        agent: 'grok',
        hostId: 'host-1',
        path: '/remote/s.jsonl',
        projectKey: 'remote-proj',
        title: 'Remote',
        createdAt: 1,
      },
    ])
    expect(watchedSessions.value).toHaveLength(1)
    expect(localStorage.getItem('sessionWatch:v1')).toContain('Remote')
  })

  it('renames a watched item title and persists it', () => {
    toggleWatch({
      agent: 'codex',
      hostId: null,
      path: '/tmp/a.jsonl',
      projectKey: 'proj-a',
      title: 'Fix auth',
    })
    const id = watchId('codex', null, '/tmp/a.jsonl')
    expect(renameWatchTitle(id, '  Deploy fix  ')).toBe(true)
    expect(watchedSessions.value[0].title).toBe('Deploy fix')
    expect(localStorage.getItem('sessionWatch:v1')).toContain('Deploy fix')
    // 空名 / 未变化 / 不存在条目 → false
    expect(renameWatchTitle(id, '   ')).toBe(false)
    expect(renameWatchTitle(id, 'Deploy fix')).toBe(false)
    expect(renameWatchTitle('nope', 'X')).toBe(false)
  })

  it('toggles preset marks on a watched item and persists them', () => {
    toggleWatch({
      agent: 'codex',
      hostId: null,
      path: '/tmp/marked.jsonl',
      projectKey: 'proj-m',
      title: 'Marked',
    })
    const id = watchId('codex', null, '/tmp/marked.jsonl')
    toggleWatchMark(id, 'important')
    toggleWatchMark(id, 'done')
    expect(watchedSessions.value[0].marks).toEqual(['important', 'done'])
    expect(localStorage.getItem('sessionWatch:v1')).toContain('important')
    // 再点一次取消；全部取消后 marks 清空
    toggleWatchMark(id, 'important')
    expect(watchedSessions.value[0].marks).toEqual(['done'])
    toggleWatchMark(id, 'done')
    expect(watchedSessions.value[0].marks).toBeUndefined()
    // 不存在 id 静默忽略
    toggleWatchMark('nope', 'important')
  })

  it('removes a watched item by id and clears its runtime', () => {
    toggleWatch({
      agent: 'claude',
      hostId: null,
      path: '/tmp/b.jsonl',
      projectKey: 'proj-b',
      title: 'Fix',
    })
    const id = watchId('claude', null, '/tmp/b.jsonl')
    watchRuntime.value = {
      [id]: { status: 'working', updatedAt: Date.now() },
    }
    removeWatch(id)
    expect(watchedSessions.value).toHaveLength(0)
    expect(watchRuntime.value[id]).toBeUndefined()
    expect(localStorage.getItem('sessionWatch:v1')).toBe('[]')
    // 不存在 id 静默忽略
    removeWatch('nope')
  })

  it('maps GUI chat session state to watch statuses', () => {
    const chat = (overrides: Partial<ChatSession> = {}) =>
      ({
        agent: 'claude',
        turnState: 'idle',
        status: 'running',
        pendingPermissions: [],
        pendingQuestions: [],
        ...overrides,
      }) as unknown as ChatSession

    expect(chatSessionWatchStatus(chat({ turnState: 'running' }))).toBe('working')
    expect(chatSessionWatchStatus(chat({ pendingPermissions: [{} as never] }))).toBe('blocked')
    expect(chatSessionWatchStatus(chat({ pendingQuestions: [{} as never] }))).toBe('blocked')
    expect(chatSessionWatchStatus(chat({ lastTurnOutcome: 'completed' }))).toBe('done')
    expect(chatSessionWatchStatus(chat({ lastTurnOutcome: 'failed' }))).toBe('failed')
    expect(chatSessionWatchStatus(chat({ status: 'error' }))).toBe('failed')
    expect(chatSessionWatchStatus(chat())).toBeNull()
  })

  it('promotes stale/idle watch states to working on fresh file activity', () => {
    toggleWatch({ agent: 'claude', hostId: null, path: '/tmp/fresh.jsonl', projectKey: 'p', title: 'T' })
    const id = findWatchByPath('claude', '/tmp/fresh.jsonl')!.id
    const now = Date.now()
    // 关注后（idle）transcript 近期有写入 → working（「关注后一直空闲」的兜底）。
    applyWatchFileActivity(id, now - 3_000, now)
    expect(watchStatus('claude', '/tmp/fresh.jsonl')).toBe('working')
    // 写入停止 → 兜底 working 回落 idle。
    applyWatchFileActivity(id, now - 60_000, now)
    expect(watchStatus('claude', '/tmp/fresh.jsonl')).toBe('idle')
    // 过期的 done（上一轮 hook 完成、新一轮没发信号）也被文件活动救回 working。
    const runtime = watchRuntime.value[id]
    watchRuntime.value = { ...watchRuntime.value, [id]: { ...runtime, status: 'done' } }
    applyWatchFileActivity(id, now - 1_000, now)
    expect(watchStatus('claude', '/tmp/fresh.jsonl')).toBe('working')
    // mtime 未知（0）不动任何状态。
    applyWatchFileActivity(id, 0, now)
    expect(watchStatus('claude', '/tmp/fresh.jsonl')).toBe('working')
  })

  it('hook signal reclaims authority over the file-activity fallback', () => {
    toggleWatch({ agent: 'codex', hostId: null, path: '/tmp/hook.jsonl', projectKey: 'p', title: 'T' })
    const id = findWatchByPath('codex', '/tmp/hook.jsonl')!.id
    const now = Date.now()
    applyWatchFileActivity(id, now - 1_000, now)
    expect(watchStatus('codex', '/tmp/hook.jsonl')).toBe('working')
    // hook 完成 → 权威 done；文件 stale 时兜底不得把权威状态拉低。
    watchRuntime.value = { ...watchRuntime.value, [id]: { status: 'done', updatedAt: now } }
    applyWatchFileActivity(id, now - 60_000, now)
    expect(watchStatus('codex', '/tmp/hook.jsonl')).toBe('done')
    // 但新一轮 hook started 信号照常覆盖一切。
    watchRuntime.value = {
      ...watchRuntime.value,
      [id]: applyWatchTurnSignal({ status: 'done', updatedAt: now }, 'started', 'p1'),
    }
    expect(watchStatus('codex', '/tmp/hook.jsonl')).toBe('working')
  })
})
