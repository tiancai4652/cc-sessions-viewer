<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import { formatSize, renderText, formatTime } from '../format'
import { highlightAllCodeBlocks, rehighlightAllCodeBlocks, canonicalLang, langLabel } from '../shikiHighlight'
import { decorateCodeBlocks } from '../codeCopy'
import { renderAllMermaid, resetMermaidForTheme } from '../mermaid'
import { renderAllMath } from '../mathRender'
import { theme } from '../settings'
import { activeHostId } from '../hostState'
import * as api from '../api'
import type { FileTreeEntry } from '../types'
import {
  IconFolder,
  IconFile,
  IconArrowUp,
  IconRefresh,
  IconClose,
  IconCheck,
  IconPencil,
  IconTrash,
} from '../components/icons'
import ConfirmModal from '../modals/ConfirmModal.vue'
import { t } from '../i18n'

const props = defineProps<{ root: string }>()
const emit = defineEmits<{ close: [] }>()

const IMAGE_EXTS = new Set(['png', 'jpg', 'jpeg', 'gif', 'webp', 'bmp', 'ico', 'avif'])
const MARKDOWN_EXTS = new Set(['md', 'markdown', 'mdx'])
const EXT_LANGS: Record<string, string> = {
  js: 'javascript', mjs: 'javascript', cjs: 'javascript',
  ts: 'typescript', mts: 'typescript', tsx: 'tsx', jsx: 'jsx',
  py: 'python', rb: 'ruby', rs: 'rust', go: 'go', java: 'java',
  c: 'c', h: 'c', cpp: 'cpp', hpp: 'cpp', cc: 'cpp', cxx: 'cpp',
  html: 'html', htm: 'html', css: 'css', scss: 'scss', sass: 'scss',
  vue: 'vue', svelte: 'svelte',
  json: 'json', jsonc: 'json', yaml: 'yaml', yml: 'yaml', toml: 'toml',
  xml: 'xml', svg: 'xml',
  sh: 'bash', bash: 'bash', zsh: 'zsh', fish: 'bash',
  ps1: 'powershell', bat: 'powershell', cmd: 'powershell',
  sql: 'sql', graphql: 'graphql', gql: 'graphql',
  ruby: 'ruby', php: 'php', swift: 'swift', kt: 'kotlin',
  dart: 'dart', dockerfile: 'dockerfile', lua: 'lua', zig: 'zig',
  diff: 'diff',
}

const MAX_ENTRIES = 500
const MAX_PREVIEW_BYTES = 1 << 20
const LAYOUT_KEY = 'fileExplorer.layout'

const path = ref(props.root)
const entries = ref<FileTreeEntry[] | null>(null)
const loading = ref(false)
const error = ref('')
const selectedPath = ref<string | null>(null)
const previewKind = ref<'markdown' | 'code' | 'text' | 'image' | 'binary' | 'error' | null>(null)
const previewText = ref('')
const previewLang = ref('')
const previewImageSrc = ref('')
const previewTruncated = ref(false)
const previewError = ref('')
const previewEl = ref<HTMLElement | null>(null)

const dirCache = new Map<string, FileTreeEntry[]>()

/** 导航/预览代际：loadDir 与 openFile 都在 `await` 前自增并记住，返回后与当前代比对，
 *  过期结果直接丢弃 —— 防止快速连点目录/文件时慢的旧请求覆盖新结果（远程延迟下必现）。 */
let navGen = 0

// —— 布局：左右 / 上下（localStorage 持久化，默认左右）——
const layout = ref<'row' | 'col'>(loadLayout())
function loadLayout(): 'row' | 'col' {
  try {
    return localStorage.getItem(LAYOUT_KEY) === 'col' ? 'col' : 'row'
  } catch {
    return 'row'
  }
}
function setLayout(v: 'row' | 'col') {
  layout.value = v
  try {
    localStorage.setItem(LAYOUT_KEY, v)
  } catch {
    /* 配额满 / 隐私模式：丢了只是下次回默认 */
  }
}

// —— 右键菜单：条目（编辑/重命名/复制完整路径/Finder/删除）+ 列表空白处（新建）+
//    预览区（编辑/复制选中内容）—— position:fixed 跟随光标，点外部关闭 ——
type FeCtxTarget =
  | { kind: 'entry'; entry: FileTreeEntry; fullPath: string }
  | { kind: 'list' }
  | { kind: 'preview' }
const feCtx = ref<{ x: number; y: number; target: FeCtxTarget } | null>(null)
const feCtxEl = ref<HTMLElement>()
let ctxToastTimer = 0

function openEntryContext(e: MouseEvent, entry: FileTreeEntry) {
  feCtx.value = {
    x: e.clientX,
    y: e.clientY,
    target: { kind: 'entry', entry, fullPath: joinPath(path.value, entry.name) },
  }
}

function openListContext(e: MouseEvent) {
  feCtx.value = { x: e.clientX, y: e.clientY, target: { kind: 'list' } }
}

function openPreviewContext(e: MouseEvent) {
  // 编辑态的 textarea 交给系统原生菜单（自带复制/粘贴），不拦截也不自定义。
  if (editMode.value) return
  e.preventDefault()
  feCtx.value = { x: e.clientX, y: e.clientY, target: { kind: 'preview' } }
}

function closeFeCtx() {
  feCtx.value = null
}

function previewSelectionText(): string {
  const sel = window.getSelection()
  return sel?.toString() ?? ''
}

function copyTextFe(text: string) {
  void navigator.clipboard?.writeText(text)
  toast.value = t('fileExplorer.copied')
  window.clearTimeout(ctxToastTimer)
  ctxToastTimer = window.setTimeout(() => { toast.value = '' }, 1600)
}

function pickCopyPath() {
  const target = feCtx.value?.target
  if (target?.kind !== 'entry') return
  copyTextFe(target.fullPath)
  closeFeCtx()
}

function pickRevealFinder() {
  const target = feCtx.value?.target
  if (target?.kind !== 'entry') return
  closeFeCtx()
  // 远程主机的路径在本机 Finder 里无意义：入口只在本地渲染。
  void api.revealInFinder(target.fullPath).catch((err) => {
    toast.value = String(err)
    window.clearTimeout(ctxToastTimer)
    ctxToastTimer = window.setTimeout(() => { toast.value = '' }, 2400)
  })
}

function pickCopySelection() {
  const text = previewSelectionText()
  if (!text) return
  copyTextFe(text)
  closeFeCtx()
}

/** 右键「编辑」：先加载文件，可编辑（文本类且未截断）才进编辑态，否则 toast 说明原因。 */
function pickEdit() {
  const target = feCtx.value?.target
  if (target?.kind !== 'entry' || target.entry.isDir) return
  closeFeCtx()
  void editEntry(target.fullPath)
}

async function editEntry(full: string) {
  selectedPath.value = full
  await openFile(full)
  if (editable.value) {
    startEdit()
    return
  }
  notifyErr(previewTruncated.value ? t('fileExplorer.editTooLarge') : t('fileExplorer.editUnsupported'))
}

function pickPreviewEdit() {
  closeFeCtx()
  startEdit()
}

function pickRename() {
  const target = feCtx.value?.target
  if (target?.kind !== 'entry') return
  closeFeCtx()
  startRename(target.entry)
}

function pickDelete() {
  const target = feCtx.value?.target
  if (target?.kind !== 'entry') return
  closeFeCtx()
  requestDelete(target.entry)
}

function pickNewFile() {
  closeFeCtx()
  startCreate('file')
}

function pickNewFolder() {
  closeFeCtx()
  startCreate('dir')
}

function onFeDocClick(e: MouseEvent) {
  if (feCtx.value && !feCtxEl.value?.contains(e.target as Node)) closeFeCtx()
}
onMounted(() => document.addEventListener('click', onFeDocClick))
onUnmounted(() => document.removeEventListener('click', onFeDocClick))

// —— 新建 / 重命名（同一个命名弹窗，mode 区分；重命名预填原名）——
const nameDialog = ref<{
  mode: 'create' | 'rename'
  kind: 'file' | 'dir'
  orig: string
  name: string
  busy: boolean
  err: string
} | null>(null)
const nameInput = ref<HTMLInputElement | null>(null)

function focusNameInput() {
  nextTick(() => {
    nameInput.value?.focus()
    nameInput.value?.select()
  })
}

function startCreate(kind: 'file' | 'dir') {
  nameDialog.value = { mode: 'create', kind, orig: '', name: '', busy: false, err: '' }
  focusNameInput()
}

function startRename(entry: FileTreeEntry) {
  nameDialog.value = {
    mode: 'rename',
    kind: entry.isDir ? 'dir' : 'file',
    orig: entry.name,
    name: entry.name,
    busy: false,
    err: '',
  }
  focusNameInput()
}

function cancelName() {
  if (nameDialog.value && !nameDialog.value.busy) nameDialog.value = null
}

function nameInvalid(name: string): boolean {
  const trimmed = name.trim()
  if (!trimmed) return true
  if (trimmed === '.' || trimmed === '..') return true
  return trimmed.includes('/') || trimmed.includes('\\')
}

async function confirmName() {
  const dlg = nameDialog.value
  if (!dlg || dlg.busy) return
  const name = dlg.name.trim()
  if (nameInvalid(name)) {
    dlg.err = t('fileExplorer.nameInvalid')
    return
  }
  dlg.busy = true
  dlg.err = ''
  if (dlg.mode === 'create') {
    await confirmCreate(dlg, name)
  } else {
    await confirmRename(dlg, name)
  }
}

async function confirmCreate(dlg: NonNullable<typeof nameDialog.value>, name: string) {
  const full = joinPath(path.value, name)
  try {
    await api.fileCreate(full, dlg.kind === 'dir')
    invalidateAll()
    await loadDir(path.value)
    if (dlg.kind === 'file') {
      const fresh = entries.value?.find((e) => e.name === name)
      if (fresh) selectedPath.value = full
      await openFile(full)
    }
    nameDialog.value = null
  } catch (e) {
    dlg.busy = false
    dlg.err = String(e)
  }
}

async function confirmRename(dlg: NonNullable<typeof nameDialog.value>, name: string) {
  const oldFull = joinPath(path.value, dlg.orig)
  const newFull = joinPath(path.value, name)
  if (newFull === oldFull) {
    nameDialog.value = null
    return
  }
  const wasSelected = selectedPath.value === oldFull
  try {
    await api.fileRename(oldFull, newFull)
    invalidateAll()
    await loadDir(path.value)
    if (wasSelected) {
      // loadDir 会清掉选中与预览；改名不改内容，把选中指到新路径并重新打开。
      selectedPath.value = newFull
      await openFile(newFull)
    }
    nameDialog.value = null
  } catch (e) {
    dlg.busy = false
    dlg.err = String(e)
  }
}

// —— 删除（软删进共享回收站）——
const deleteTarget = ref<{ full: string; name: string; isDir: boolean; busy: boolean } | null>(null)

function requestDelete(e: FileTreeEntry) {
  deleteTarget.value = {
    full: joinPath(path.value, e.name),
    name: e.name,
    isDir: e.isDir,
    busy: false,
  }
}

function cancelDelete() {
  if (deleteTarget.value && !deleteTarget.value.busy) deleteTarget.value = null
}

async function confirmDelete() {
  const target = deleteTarget.value
  if (!target || target.busy) return
  target.busy = true
  try {
    await api.fileDelete(target.full)
    if (selectedPath.value === target.full) {
      selectedPath.value = null
      previewKind.value = null
      previewText.value = ''
      previewTruncated.value = false
    }
    invalidateAll()
    await loadDir(path.value)
    deleteTarget.value = null
  } catch (e) {
    target.busy = false
    deleteTarget.value = null
    notifyErr(String(e))
  }
}

// —— 文本 / 代码编辑 ——
const editMode = ref(false)
const editDraft = ref('')
const editSaving = ref(false)

/** 当前预览文件是否允许编辑：仅限可读文本（code/text/markdown）且未被截断（截断文件
 *  保存会丢后半内容，故禁用）；binary / image / error 一律不可编辑。 */
const editable = computed(() =>
  (previewKind.value === 'code' || previewKind.value === 'text' || previewKind.value === 'markdown')
  && !!selectedPath.value
  && !previewTruncated.value
)

function startEdit() {
  if (!editable.value) return
  editMode.value = true
  editDraft.value = previewText.value
  nextTick(() => {
    const ta = editTextarea.value
    if (ta) {
      ta.focus()
      ta.setSelectionRange(ta.value.length, ta.value.length)
    }
  })
}

function cancelEdit() {
  editMode.value = false
  editDraft.value = ''
}

const editTextarea = ref<HTMLTextAreaElement | null>(null)

async function saveEdit() {
  if (!selectedPath.value || editSaving.value) return
  editSaving.value = true
  try {
    await api.fileWriteText(selectedPath.value, editDraft.value)
    editMode.value = false
    // 重新从磁盘读一遍，让语言判定 / 截断标记 / 渲染都回到权威状态。
    await openFile(selectedPath.value)
  } catch (e) {
    notifyErr(String(e))
  } finally {
    editSaving.value = false
  }
}

const toast = ref('')
let toastTimer = 0
function notifyErr(message: string) {
  toast.value = message
  window.clearTimeout(toastTimer)
  toastTimer = window.setTimeout(() => { toast.value = '' }, 4000)
}

const isRoot = computed(() => {
  const p = path.value.replace(/\/+$/, '')
  return p === '' || p === '/'
})

const crumbs = computed(() => {
  const p = path.value.replace(/\/+$/, '')
  if (!p) return []
  const parts = p.split('/').filter(Boolean)
  const list: { label: string; full: string }[] = []
  for (let i = 0; i < parts.length; i++) {
    const full = '/' + parts.slice(0, i + 1).join('/')
    list.push({ label: parts[i], full })
  }
  return list
})

const renderedMd = computed(() => {
  if (previewKind.value !== 'markdown') return ''
  return renderText(previewText.value)
})

function langFromFilename(name: string): string {
  const ext = name.split('.').pop()?.toLowerCase() ?? ''
  return canonicalLang(EXT_LANGS[ext] ?? '')
}

function classifyExt(ext: string, name: string): 'markdown' | 'code' | 'text' {
  if (MARKDOWN_EXTS.has(ext) || name.endsWith('.md')) return 'markdown'
  if (EXT_LANGS[ext] || name.endsWith('.dockerfile') || name.includes('Dockerfile')) return 'code'
  return 'text'
}

function joinPath(base: string, name: string): string {
  return base.endsWith('/') ? base + name : base + '/' + name
}

/** 目录缓存全清 —— 本目录的任何增删改都会让相关目录缓存失效。 */
function invalidateAll() {
  dirCache.clear()
}

async function loadDir(dir: string) {
  const gen = ++navGen
  loading.value = true
  error.value = ''
  try {
    let list = dirCache.get(dir)
    if (!list) {
      list = await api.listDirFiles(dir, MAX_ENTRIES)
      dirCache.set(dir, list)
    }
    if (gen !== navGen) return
    entries.value = list
    selectedPath.value = null
    previewKind.value = null
    previewText.value = ''
    editMode.value = false
  } catch (e) {
    if (gen !== navGen) return
    error.value = String(e)
    entries.value = null
  } finally {
    if (gen === navGen) loading.value = false
  }
}

function enterDir(dir: string) {
  path.value = dir
  void loadDir(dir)
}

function goUp() {
  const p = path.value.replace(/\/+$/, '')
  const idx = p.lastIndexOf('/')
  if (idx <= 0) { enterDir('/'); return }
  enterDir(p.slice(0, idx))
}

function refresh() {
  invalidateAll()
  void loadDir(path.value)
}

async function openFile(full: string) {
  const gen = ++navGen
  const ext = (full.split('.').pop() || '').toLowerCase()
  const isImage = IMAGE_EXTS.has(ext)
  try {
    const res = await api.readTextFile(full, MAX_PREVIEW_BYTES)
    if (gen !== navGen) return
    if (res.binary) {
      if (isImage) {
        try {
          const img = await api.readFileBase64(full)
          if (gen !== navGen) return
          previewImageSrc.value = `data:${img.mediaType};base64,${img.data}`
          previewKind.value = 'image'
        } catch {
          if (gen !== navGen) return
          previewKind.value = 'binary'
        }
      } else {
        previewKind.value = 'binary'
      }
      previewText.value = ''
      previewTruncated.value = false
      editMode.value = false
      return
    }
    previewText.value = res.content
    previewTruncated.value = res.truncated
    const kind = classifyExt(ext, full)
    if (kind === 'markdown') {
      previewKind.value = 'markdown'
    } else if (kind === 'code') {
      previewKind.value = 'code'
      previewLang.value = langFromFilename(full)
    } else {
      previewKind.value = 'text'
    }
    editMode.value = false
  } catch (e) {
    if (gen !== navGen) return
    previewKind.value = 'error'
    previewError.value = String(e)
  }
}

async function openEntry(e: FileTreeEntry) {
  const full = joinPath(path.value, e.name)
  if (e.isDir) {
    selectedPath.value = null
    enterDir(full)
    return
  }
  selectedPath.value = full
  await openFile(full)
}

function afterPreview() {
  const el = previewEl.value
  if (!el) return
  if (previewKind.value === 'markdown') {
    void highlightAllCodeBlocks(el)
    renderAllMath(el)
    void renderAllMermaid(el)
  } else if (previewKind.value === 'code' || previewKind.value === 'text') {
    void highlightAllCodeBlocks(el)
  }
  // 预览区代码块（md 围栏 + 整文件 code）加悬浮复制按钮，与聊天侧一致。
  decorateCodeBlocks(el, 'pre.code-block')
}

watch(theme, () => {
  const el = previewEl.value
  if (!el) return
  rehighlightAllCodeBlocks(el)
  resetMermaidForTheme(el)
})

watch([previewKind, previewText], () => {
  nextTick(afterPreview)
})

onMounted(() => {
  void loadDir(path.value)
})

// root 变化（同层切换模式下切项目）→ 重定位并清缓存。
watch(() => props.root, (newRoot) => {
  if (!newRoot) return
  dirCache.clear()
  path.value = newRoot
  void loadDir(newRoot)
})
</script>

<template>
  <div class="file-explorer">
    <header class="fe-topbar">
      <div class="fe-crumbs">
        <button class="fe-crumb" :disabled="path === '/' || !path" @click="enterDir('/')">
          /
        </button>
        <template v-for="c in crumbs" :key="c.full">
          <span class="fe-sep">&rsaquo;</span>
          <button class="fe-crumb" :disabled="c.full === path" @click="enterDir(c.full)">
            {{ c.label }}
          </button>
        </template>
      </div>
      <div class="fe-actions">
        <!-- 新建入口带文字：纯图标按钮用户找不到（2026-09-10 纠正同款问题） -->
        <button class="fe-btn fe-btn-labeled" :title="t('fileExplorer.newFile')" @click="startCreate('file')">
          <IconFile />
          <span>{{ t('fileExplorer.newFile') }}</span>
        </button>
        <button class="fe-btn fe-btn-labeled" :title="t('fileExplorer.newFolder')" @click="startCreate('dir')">
          <IconFolder />
          <span>{{ t('fileExplorer.newFolder') }}</span>
        </button>
        <button class="fe-btn" :disabled="isRoot" :title="t('fileExplorer.goUp')" @click="goUp">
          <IconArrowUp />
        </button>
        <button class="fe-btn" :title="t('fileExplorer.refresh')" @click="refresh">
          <IconRefresh />
        </button>
        <!-- 布局切换：带文字的分段控件（图标按钮用户找不到 —— 2026-09-10 用户反馈） -->
        <div class="fe-layout-switch" role="group" :aria-label="t('fileExplorer.layoutSwitch')">
          <button
            :class="{ active: layout === 'row' }"
            @click="setLayout('row')"
          >{{ t('fileExplorer.layoutRow') }}</button>
          <button
            :class="{ active: layout === 'col' }"
            @click="setLayout('col')"
          >{{ t('fileExplorer.layoutCol') }}</button>
        </div>
        <button class="fe-btn" :title="t('common.close')" @click="emit('close')">
          <IconClose />
        </button>
      </div>
    </header>
    <div class="fe-body" :class="layout">
      <div class="fe-list" @contextmenu.prevent="openListContext">
        <div v-if="loading" class="fe-status">{{ t('fileExplorer.loading') }}</div>
        <div v-else-if="error" class="fe-status fe-error-status">{{ error }}</div>
        <div v-else-if="!entries || entries.length === 0" class="fe-status">
          {{ t('fileExplorer.emptyDir') }}
        </div>
        <div v-else class="fe-list-inner">
          <div
            v-for="e in entries"
            :key="e.name"
            class="fe-item"
            :class="{ active: selectedPath === joinPath(path, e.name) }"
            @click="openEntry(e)"
            @contextmenu.prevent.stop="openEntryContext($event, e)"
          >
            <IconFolder v-if="e.isDir" class="fe-ico dir" />
            <IconFile v-else class="fe-ico" />
            <span class="fe-name">{{ e.name }}</span>
            <span class="fe-meta">{{ e.isDir ? formatTime(e.mtimeMs) : formatSize(e.size) }}</span>
            <button
              class="fe-item-del"
              v-tooltip="t('fileExplorer.delete')"
              :aria-label="t('fileExplorer.delete')"
              @click.stop="requestDelete(e)"
            >
              <IconTrash />
            </button>
          </div>
        </div>
      </div>
      <!-- 预览区右键：复制选中的内容（编辑态交回系统原生菜单）。 -->
      <div class="fe-preview" ref="previewEl" @contextmenu="openPreviewContext">
        <!-- 条目 / 预览区右键菜单（position:fixed 跟随光标，点外部关闭） -->
        <div
          v-if="feCtx"
          ref="feCtxEl"
          class="fe-ctx-menu"
          :style="{ left: feCtx.x + 'px', top: feCtx.y + 'px' }"
        >
          <template v-if="feCtx.target.kind === 'entry'">
            <button
              v-if="!feCtx.target.entry.isDir"
              class="fe-ctx-item"
              @click="pickEdit"
            >
              {{ t('fileExplorer.edit') }}
            </button>
            <button class="fe-ctx-item" @click="pickRename">
              {{ t('fileExplorer.rename') }}
            </button>
            <button class="fe-ctx-item" @click="pickCopyPath">
              {{ t('fileExplorer.copyPath') }}
            </button>
            <button
              v-if="activeHostId === null"
              class="fe-ctx-item"
              @click="pickRevealFinder"
            >
              {{ t('fileExplorer.revealFinder') }}
            </button>
            <div class="fe-ctx-sep"></div>
            <button class="fe-ctx-item fe-ctx-danger" @click="pickDelete">
              {{ t('fileExplorer.delete') }}
            </button>
          </template>
          <template v-else-if="feCtx.target.kind === 'list'">
            <button class="fe-ctx-item" @click="pickNewFile">
              {{ t('fileExplorer.newFile') }}
            </button>
            <button class="fe-ctx-item" @click="pickNewFolder">
              {{ t('fileExplorer.newFolder') }}
            </button>
          </template>
          <template v-else>
            <button v-if="editable && !editMode" class="fe-ctx-item" @click="pickPreviewEdit">
              {{ t('fileExplorer.edit') }}
            </button>
            <button
              class="fe-ctx-item"
              :disabled="!previewSelectionText()"
              @click="pickCopySelection"
            >
              {{ t('fileExplorer.copySelection') }}
            </button>
          </template>
        </div>
        <div class="fe-preview-tools" v-if="previewKind === 'markdown' || previewKind === 'code' || previewKind === 'text'">
          <template v-if="!editMode">
            <span v-if="previewTruncated" class="fe-no-edit" :title="t('fileExplorer.editTooLarge')">
              {{ t('fileExplorer.noEdit') }}
            </span>
            <button
              v-else
              class="fe-btn fe-btn-labeled fe-edit-btn"
              v-tooltip="t('fileExplorer.edit')"
              @click="startEdit"
            >
              <IconPencil />
              <span>{{ t('fileExplorer.edit') }}</span>
            </button>
          </template>
          <template v-else>
            <button class="fe-btn" v-tooltip="t('fileExplorer.save')" :disabled="editSaving" @click="saveEdit">
              <IconCheck />
            </button>
            <button class="fe-btn" v-tooltip="t('common.cancel')" :disabled="editSaving" @click="cancelEdit">
              <IconClose />
            </button>
          </template>
        </div>
        <div v-if="toast" class="fe-toast">{{ toast }}</div>
        <div v-if="!previewKind" class="fe-preview-hint">
          {{ t('fileExplorer.selectHint') }}
        </div>
        <div v-else-if="previewKind === 'error'" class="fe-preview-error">
          {{ previewError }}
        </div>
        <div v-else-if="previewKind === 'binary'" class="fe-preview-hint">
          {{ t('fileExplorer.binaryPreview') }}
        </div>
        <div v-else-if="previewKind === 'image'" class="fe-preview-image-wrap">
          <img :src="previewImageSrc" class="fe-preview-image" alt="" />
        </div>
        <textarea
          v-else-if="editMode"
          ref="editTextarea"
          v-model="editDraft"
          class="fe-editor"
          spellcheck="false"
        ></textarea>
        <div v-else-if="previewKind === 'markdown'" class="fe-preview-md">
          <div v-html="renderedMd"></div>
          <div v-if="previewTruncated" class="fe-truncated-warn">
            {{ t('fileExplorer.truncatedWarn') }}
          </div>
        </div>
        <div v-else-if="previewKind === 'code' || previewKind === 'text'">
          <div class="fe-preview-lang" v-if="previewKind === 'code' && previewLang">
            {{ langLabel(previewLang) || previewLang }}
          </div>
          <pre
            v-if="previewKind === 'code'"
            class="code-block"
            :data-lang="previewLang"
          ><code>{{ previewText }}</code></pre>
          <pre v-else class="fe-text-preview">{{ previewText }}</pre>
          <div v-if="previewTruncated" class="fe-truncated-warn">
            {{ t('fileExplorer.truncatedWarn') }}
          </div>
        </div>
      </div>
    </div>

    <!-- 新建 / 重命名命名弹窗（同一个弹窗，mode 区分标题与提交动作） -->
    <div v-if="nameDialog" class="app-overlay" @click.self="cancelName">
      <div class="modal rename-modal">
        <h3>
          {{ nameDialog.mode === 'rename'
            ? t('fileExplorer.renameTitle')
            : (nameDialog.kind === 'file' ? t('fileExplorer.newFileTitle') : t('fileExplorer.newFolderTitle')) }}
        </h3>
        <input
          ref="nameInput"
          v-model="nameDialog.name"
          type="text"
          class="rename-input"
          :placeholder="nameDialog.kind === 'file' ? 'notes.txt' : 'my-folder'"
          :disabled="nameDialog.busy"
          spellcheck="false"
          @keydown.enter.prevent="confirmName"
          @keydown.esc.prevent="cancelName"
        />
        <div v-if="nameDialog.err" class="fe-dialog-err">{{ nameDialog.err }}</div>
        <div class="modal-actions">
          <button class="btn" :disabled="nameDialog.busy" @click="cancelName">
            {{ t('common.cancel') }}
          </button>
          <button class="btn primary" :disabled="nameDialog.busy" @click="confirmName">
            {{ t('common.ok') }}
          </button>
        </div>
      </div>
    </div>

    <!-- 删除确认（软删进共享回收站） -->
    <ConfirmModal
      :show="!!deleteTarget"
      :title="deleteTarget?.isDir ? t('fileExplorer.deleteFolderTitle') : t('fileExplorer.deleteFileTitle')"
      :message="t('fileExplorer.deleteConfirm', { name: deleteTarget?.name ?? '' })"
      :ok-text="t('fileExplorer.delete')"
      :danger="true"
      @confirm="confirmDelete"
      @cancel="cancelDelete"
    />
  </div>
</template>

<style scoped>
.file-explorer {
  display: flex;
  flex-direction: column;
  height: 100%;
  /* 嵌入 flex 容器（会话列表同层切换）时由 flex 分配空间，全屏层时回落 height:100%。 */
  flex: 1 1 auto;
  min-height: 0;
  background: var(--surface);
  overflow: hidden;
}
.fe-topbar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 4px 8px;
  border-bottom: 1px solid var(--border);
  background: var(--surface);
  min-height: 36px;
  gap: 8px;
}
.fe-crumbs {
  display: flex;
  align-items: center;
  gap: 2px;
  flex: 1;
  overflow-x: auto;
  min-width: 0;
}
.fe-crumb {
  background: none;
  border: none;
  padding: 2px 6px;
  cursor: pointer;
  color: var(--text);
  font-size: 13px;
  white-space: nowrap;
  border-radius: 4px;
}
.fe-crumb:hover { background: var(--surface-hover); }
.fe-crumb:disabled { opacity: 0.6; cursor: default; background: none; }
.fe-sep { color: var(--text-mute); font-size: 14px; }
.fe-actions { display: flex; gap: 2px; }
.fe-btn {
  background: none; border: none; padding: 4px; cursor: pointer;
  color: var(--text); border-radius: 4px; display: flex; align-items: center;
}
.fe-btn:hover { background: var(--surface-hover); }
.fe-btn:disabled { opacity: 0.4; cursor: default; }
/* 带文字按钮（新建/编辑）：纯图标按钮用户找不到（2026-09-10 纠正） */
.fe-btn-labeled {
  gap: 5px;
  padding: 4px 8px;
  font-size: 12px;
  white-space: nowrap;
}
/* 布局切换分段控件：带文字（左右 | 上下），比纯图标按钮显眼 */
.fe-layout-switch {
  display: flex;
  border: 1px solid var(--border-strong);
  border-radius: 6px;
  overflow: hidden;
  margin: 0 4px;
}
.fe-layout-switch button {
  background: none;
  border: none;
  padding: 3px 10px;
  font-size: 12px;
  cursor: pointer;
  color: var(--text-mute);
  white-space: nowrap;
}
.fe-layout-switch button + button { border-left: 1px solid var(--border-strong); }
.fe-layout-switch button.active {
  background: var(--surface-active);
  color: var(--text);
  font-weight: 600;
}
/* 右键菜单：跟随光标的浮层 */
.fe-ctx-menu {
  position: fixed;
  z-index: 90;
  min-width: 168px;
  padding: 4px;
  background: var(--surface);
  border: 1px solid var(--border-strong);
  border-radius: 8px;
  box-shadow: 0 8px 24px rgba(0, 0, 0, 0.18);
}
.fe-ctx-item {
  display: block;
  width: 100%;
  text-align: left;
  background: none;
  border: none;
  padding: 6px 10px;
  font-size: 13px;
  border-radius: 5px;
  cursor: pointer;
  color: var(--text);
  white-space: nowrap;
}
.fe-ctx-item:hover:not(:disabled) { background: var(--surface-hover); }
.fe-ctx-item:disabled { color: var(--text-mute); cursor: default; opacity: 0.55; }
.fe-ctx-danger { color: var(--danger, #e53e3e); }
.fe-ctx-sep {
  height: 1px;
  margin: 4px 6px;
  background: var(--border);
}
.fe-body {
  display: flex;
  flex: 1;
  overflow: hidden;
  min-height: 0;
}
/* 上下布局：目录树在上、预览在下 */
.fe-body.col {
  flex-direction: column;
}
.fe-body.col .fe-list {
  width: auto;
  min-width: 0;
  max-height: 220px;
  flex: 0 0 auto;
  border-right: none;
  border-bottom: 1px solid var(--border);
}
.fe-body.col .fe-preview {
  flex: 1 1 auto;
  min-height: 0;
}
.fe-list {
  width: 260px;
  min-width: 180px;
  overflow-y: auto;
  border-right: 1px solid var(--border);
  background: var(--surface);
  flex-shrink: 0;
}
.fe-list-inner {
  display: flex;
  flex-direction: column;
}
.fe-item {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 4px 8px;
  background: none;
  border: none;
  cursor: pointer;
  text-align: left;
  width: 100%;
  font-size: 13px;
  color: var(--text);
  border-radius: 0;
}
.fe-item:hover { background: var(--surface-hover); }
.fe-item.active { background: var(--surface-active); color: var(--text); }
.fe-ico { flex-shrink: 0; width: 16px; height: 16px; }
.fe-ico.dir { color: var(--text-mute); }
.fe-name { flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.fe-meta { font-size: 11px; color: var(--text-mute); white-space: nowrap; }
.fe-item-del {
  flex-shrink: 0;
  display: none;
  align-items: center;
  background: none;
  border: none;
  padding: 2px;
  cursor: pointer;
  color: var(--text-mute);
  border-radius: 4px;
}
.fe-item-del:hover { color: var(--danger, #e53e3e); background: var(--surface-hover); }
.fe-item:hover .fe-item-del { display: flex; }
.fe-preview {
  flex: 1;
  overflow: auto;
  padding: 16px;
  background: var(--surface);
  position: relative;
  /* 全局 .app 是 user-select:none；预览内容（md/code/text）必须能选中复制（2026-09-22）。
     右键「复制选中」菜单依赖 getSelection，不解禁它永远置灰。 */
  user-select: text;
  -webkit-user-select: text;
}
.fe-preview-tools {
  position: absolute;
  top: 8px;
  right: 10px;
  display: flex;
  align-items: center;
  gap: 2px;
  z-index: 2;
  background: var(--surface);
  border-radius: 6px;
}
.fe-no-edit {
  font-size: 11px;
  color: var(--text-mute);
  padding: 2px 6px;
}
.fe-editor {
  width: 100%;
  height: 100%;
  min-height: 200px;
  border: none;
  outline: none;
  resize: none;
  background: var(--surface);
  color: var(--text);
  font-family: 'SF Mono', 'Menlo', 'Consolas', monospace;
  font-size: 13px;
  line-height: 1.55;
  tab-size: 2;
}
.fe-dialog-err {
  color: var(--danger, #e53e3e);
  font-size: 12px;
  margin: 6px 0 0;
}
.fe-toast {
  position: absolute;
  top: 8px;
  left: 50%;
  transform: translateX(-50%);
  z-index: 5;
  max-width: 90%;
  padding: 6px 14px;
  background: var(--surface-hover);
  border: 1px solid var(--border);
  border-radius: 6px;
  font-size: 12px;
  color: var(--danger, #e53e3e);
  white-space: pre-wrap;
  word-break: break-word;
}
.fe-status {
  padding: 24px 16px;
  text-align: center;
  color: var(--text-mute);
  font-size: 13px;
}
.fe-error-status { color: var(--danger, #e53e3e); }
.fe-preview-hint {
  display: flex;
  align-items: center;
  justify-content: center;
  height: 100%;
  color: var(--text-mute);
  font-size: 14px;
}
.fe-preview-error {
  color: var(--danger, #e53e3e);
  font-size: 13px;
}
.fe-preview-image-wrap {
  display: flex;
  align-items: flex-start;
  justify-content: center;
}
.fe-preview-image {
  max-width: 100%;
  max-height: 80vh;
  object-fit: contain;
}
.fe-preview-lang {
  font-size: 11px;
  color: var(--text-mute);
  margin-bottom: 8px;
  text-transform: uppercase;
  letter-spacing: 0.5px;
}
.fe-preview-md {
  max-width: 800px;
}
.fe-text-preview {
  white-space: pre-wrap;
  word-break: break-word;
  margin: 0;
  font-size: 13px;
  line-height: 1.5;
  color: var(--text);
}
.fe-truncated-warn {
  margin-top: 12px;
  padding: 6px 12px;
  background: var(--surface-hover);
  border: 1px solid var(--border);
  border-radius: 6px;
  font-size: 12px;
  color: var(--text-mute);
}
</style>
