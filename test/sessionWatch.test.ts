import { beforeEach, describe, expect, it } from 'vitest'
import {
  applyWatchTurnSignal,
  chatSessionWatchStatus,
  findWatchByPath,
  isWatched,
  removeWatch,
  renameWatchTitle,
  resetSessionWatchForTests,
  restoreSessionWatchFromStorageForTests,
  toggleWatch,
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
})
