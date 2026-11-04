import { describe, expect, it } from 'vitest'
import {
  buildWatchSessionMeta,
  findConflictingGuiChatTabs,
  matchWatchProject,
  resolveCurrentViewingTarget,
} from '../src/useWatchOpen'
import type { ProjectInfo } from '../src/types'

describe('useWatchOpen helpers', () => {
  it('resolveCurrentViewingTarget prioritizes non-shell TUI tabs over view tabs', () => {
    expect(
      resolveCurrentViewingTarget(
        'host-1',
        { agent: 'claude', sessionPath: '/tmp/a.jsonl', isShell: false },
        { uiId: 1, type: 'session', agent: 'codex', session: { path: '/tmp/b.jsonl' } },
      ),
    ).toEqual({
      agent: 'claude',
      hostId: 'host-1',
      path: '/tmp/a.jsonl',
    })
  })

  it('resolveCurrentViewingTarget falls back to session or GUI chat view tab', () => {
    expect(
      resolveCurrentViewingTarget(
        null,
        { agent: 'claude', sessionPath: '/tmp/a.jsonl', isShell: true },
        { uiId: 2, type: 'chat', agent: 'opencode', chatSession: { sessionId: 'ses_123' } },
      ),
    ).toEqual({
      agent: 'opencode',
      hostId: null,
      path: null,
      sessionId: 'ses_123',
    })
  })

  it('matchWatchProject resolves projectKey and cwd by dirName or displayPath', () => {
    const listed: ProjectInfo[] = [
      { dirName: '-Users-demo-proj', displayPath: '/Users/demo/proj', sessionCount: 3 },
    ]
    expect(
      matchWatchProject({ projectKey: '-Users-demo-proj', path: '/Users/demo/.claude/a.jsonl' }, listed),
    ).toEqual({
      projectKey: '-Users-demo-proj',
      cwd: '/Users/demo/proj',
    })
  })

  it('findConflictingGuiChatTabs returns only GUI chat tabs matching sessionId or path', () => {
    const ids = findConflictingGuiChatTabs(
      [
        { uiId: 10, type: 'session', agent: 'claude', session: { path: '/tmp/s.jsonl' } },
        { uiId: 11, type: 'chat', agent: 'claude', chatSession: { sessionId: 's-1' } },
        { uiId: 12, type: 'chat', agent: 'claude', sourceSession: { path: '/tmp/s.jsonl' }, chatSession: { sessionId: 's-2' } },
      ],
      { sessionId: 's-1', path: '/tmp/s.jsonl' },
    )
    expect(ids).toEqual([11, 12])
  })

  it('buildWatchSessionMeta constructs a normalized SessionMeta', () => {
    const meta = buildWatchSessionMeta(
      {
        id: 'claude\0local\0/tmp/demo.jsonl',
        agent: 'claude',
        hostId: null,
        path: '/tmp/demo.jsonl',
        projectKey: 'proj',
        title: 'Demo Title',
        sessionId: 'demo-id',
        createdAt: 1000,
      },
      '/work/dir',
    )
    expect(meta.id).toBe('demo-id')
    expect(meta.cwd).toBe('/work/dir')
    expect(meta.title).toBe('Demo Title')
  })
})
