<script setup lang="ts">
import { computed, nextTick, onMounted, ref, watch } from 'vue'
import { formatSize, renderText, formatTime } from '../format'
import { highlightAllCodeBlocks, rehighlightAllCodeBlocks, canonicalLang, langLabel } from '../shikiHighlight'
import { renderAllMermaid, resetMermaidForTheme } from '../mermaid'
import { renderAllMath } from '../mathRender'
import { theme } from '../settings'
import * as api from '../api'
import type { FileTreeEntry } from '../types'
import { IconFolder, IconFile, IconArrowUp, IconRefresh, IconClose } from '../components/icons'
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
  dirCache.delete(path.value)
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
        <button class="fe-btn" :disabled="isRoot" :title="t('fileExplorer.goUp')" @click="goUp">
          <IconArrowUp />
        </button>
        <button class="fe-btn" :title="t('fileExplorer.refresh')" @click="refresh">
          <IconRefresh />
        </button>
        <button class="fe-btn" :title="t('common.close')" @click="emit('close')">
          <IconClose />
        </button>
      </div>
    </header>
    <div class="fe-body">
      <div class="fe-list">
        <div v-if="loading" class="fe-status">{{ t('fileExplorer.loading') }}</div>
        <div v-else-if="error" class="fe-status fe-error-status">{{ error }}</div>
        <div v-else-if="!entries || entries.length === 0" class="fe-status">
          {{ t('fileExplorer.emptyDir') }}
        </div>
        <div v-else class="fe-list-inner">
          <button
            v-for="e in entries"
            :key="e.name"
            class="fe-item"
            :class="{ active: selectedPath === joinPath(path, e.name) }"
            @click="openEntry(e)"
          >
            <IconFolder v-if="e.isDir" class="fe-ico dir" />
            <IconFile v-else class="fe-ico" />
            <span class="fe-name">{{ e.name }}</span>
            <span class="fe-meta">{{ e.isDir ? formatTime(e.mtimeMs) : formatSize(e.size) }}</span>
          </button>
        </div>
      </div>
      <div class="fe-preview" ref="previewEl">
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
.fe-body {
  display: flex;
  flex: 1;
  overflow: hidden;
}
.fe-list {
  width: 260px;
  min-width: 180px;
  overflow-y: auto;
  border-right: 1px solid var(--border);
  background: var(--surface);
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
.fe-preview {
  flex: 1;
  overflow: auto;
  padding: 16px;
  background: var(--surface);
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