import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'

const {
  fileCreateMock,
  fileDeleteMock,
  fileRenameMock,
  fileWriteTextMock,
  listDirFilesMock,
  readTextFileMock,
  revealInFinderMock,
} = vi.hoisted(() => ({
  fileCreateMock: vi.fn(),
  fileDeleteMock: vi.fn(),
  fileRenameMock: vi.fn(),
  fileWriteTextMock: vi.fn(),
  listDirFilesMock: vi.fn(),
  readTextFileMock: vi.fn(),
  revealInFinderMock: vi.fn(),
}))

vi.mock('../../src/api', () => ({
  fileCreate: fileCreateMock,
  fileDelete: fileDeleteMock,
  fileRename: fileRenameMock,
  fileWriteText: fileWriteTextMock,
  listDirFiles: listDirFilesMock,
  readTextFile: readTextFileMock,
  revealInFinder: revealInFinderMock,
  readFileBase64: vi.fn(),
}))

vi.mock('../../src/shikiHighlight', () => ({
  highlightAllCodeBlocks: vi.fn(async () => {}),
  rehighlightAllCodeBlocks: vi.fn(),
  canonicalLang: (lang: string) => lang,
  langLabel: () => '',
}))

vi.mock('../../src/codeCopy', () => ({ decorateCodeBlocks: vi.fn() }))
vi.mock('../../src/mermaid', () => ({
  renderAllMermaid: vi.fn(),
  resetMermaidForTheme: vi.fn(),
}))
vi.mock('../../src/mathRender', () => ({ renderAllMath: vi.fn() }))

import FileExplorerView from '../../src/views/FileExplorerView.vue'
import { vTooltip } from '../../src/tooltip'
import { setLang } from '../../src/settings'

enableAutoUnmount(afterEach)

const entries = [
  { name: 'a.txt', relPath: 'a.txt', isDir: false, size: 12, mtimeMs: 1 },
  { name: 'sub', relPath: 'sub', isDir: true, size: 0, mtimeMs: 2 },
]

const factory = () =>
  mount(FileExplorerView, {
    props: { root: '/proj' },
    global: { directives: { tooltip: vTooltip } },
  })

const menuLabels = (wrapper: ReturnType<typeof factory>) =>
  wrapper.findAll('.fe-ctx-item').map((b) => b.text())

describe('FileExplorerView discoverability', () => {
  beforeEach(() => {
    setLang('en')
    vi.clearAllMocks()
    listDirFilesMock.mockResolvedValue(entries)
    readTextFileMock.mockResolvedValue({ content: 'hello world', truncated: false, binary: false })
    fileCreateMock.mockResolvedValue(undefined)
    fileRenameMock.mockResolvedValue(undefined)
    fileDeleteMock.mockResolvedValue(undefined)
    fileWriteTextMock.mockResolvedValue(undefined)
    revealInFinderMock.mockResolvedValue(undefined)
  })

  it('shows labeled New file / New folder buttons in the toolbar', async () => {
    const wrapper = factory()
    await flushPromises()
    const labels = wrapper.findAll('.fe-topbar .fe-btn').map((b) => b.text())
    expect(labels).toContain('New file')
    expect(labels).toContain('New folder')
  })

  it('opens a create dialog from the toolbar button and calls file_create', async () => {
    const wrapper = factory()
    await flushPromises()
    await wrapper.findAll('.fe-topbar .fe-btn').find((b) => b.text() === 'New folder')!.trigger('click')
    expect(wrapper.find('.rename-modal h3').text()).toBe('New folder')
    await wrapper.find('input.rename-input').setValue('docs')
    await wrapper.find('.modal-actions .btn.primary').trigger('click')
    await flushPromises()
    expect(fileCreateMock).toHaveBeenCalledWith('/proj/docs', true)
    expect(wrapper.find('.rename-modal').exists()).toBe(false)
  })

  it('context menu on a file offers Edit / Rename / Copy path / Finder / Delete', async () => {
    const wrapper = factory()
    await flushPromises()
    await wrapper.findAll('.fe-item')[0].trigger('contextmenu')
    expect(menuLabels(wrapper)).toEqual([
      'Edit',
      'Rename',
      'Copy full path',
      'Reveal in Finder',
      'Delete',
    ])
  })

  it('context menu on a folder has no Edit entry', async () => {
    const wrapper = factory()
    await flushPromises()
    await wrapper.findAll('.fe-item')[1].trigger('contextmenu')
    expect(menuLabels(wrapper)).toEqual(['Rename', 'Copy full path', 'Reveal in Finder', 'Delete'])
  })

  it('right-click on blank list area offers New file / New folder', async () => {
    const wrapper = factory()
    await flushPromises()
    await wrapper.find('.fe-list').trigger('contextmenu')
    expect(menuLabels(wrapper)).toEqual(['New file', 'New folder'])
    // 条目上的右键不冒泡到列表（不会被“新建”菜单覆盖）
    await wrapper.findAll('.fe-item')[0].trigger('contextmenu')
    expect(menuLabels(wrapper)).not.toContain('New file')
  })

  it('renames via context menu dialog and calls file_rename', async () => {
    const wrapper = factory()
    await flushPromises()
    await wrapper.findAll('.fe-item')[0].trigger('contextmenu')
    await wrapper.findAll('.fe-ctx-item').find((b) => b.text() === 'Rename')!.trigger('click')
    expect(wrapper.find('.rename-modal h3').text()).toBe('Rename')
    const input = wrapper.find('input.rename-input')
    expect((input.element as HTMLInputElement).value).toBe('a.txt')
    await input.setValue('b.txt')
    await wrapper.find('.modal-actions .btn.primary').trigger('click')
    await flushPromises()
    expect(fileRenameMock).toHaveBeenCalledWith('/proj/a.txt', '/proj/b.txt')
  })

  it('editing a file shows a labeled Edit button and preview context menu offers Edit', async () => {
    const wrapper = factory()
    await flushPromises()
    await wrapper.findAll('.fe-item')[0].trigger('click')
    await flushPromises()
    expect(wrapper.find('.fe-edit-btn').text()).toBe('Edit')
    await wrapper.find('.fe-preview').trigger('contextmenu')
    expect(menuLabels(wrapper)).toEqual(['Edit', 'Copy selection'])
  })

  it('saving edits calls file_write_text with the draft', async () => {
    const wrapper = factory()
    await flushPromises()
    await wrapper.findAll('.fe-item')[0].trigger('click')
    await flushPromises()
    await wrapper.find('.fe-edit-btn').trigger('click')
    await wrapper.find('textarea.fe-editor').setValue('updated content')
    await wrapper.find('.fe-preview-tools .fe-btn').trigger('click')
    await flushPromises()
    expect(fileWriteTextMock).toHaveBeenCalledWith('/proj/a.txt', 'updated content')
  })
})
