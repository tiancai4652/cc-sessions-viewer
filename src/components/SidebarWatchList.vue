<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref } from 'vue'
import { t } from '../i18n'
import { shortName } from '../format'
import { IconClose, IconGripVertical, IconPencil } from './icons'
import {
  WATCH_MARKS,
  removeWatch,
  renameWatchTitle,
  reorderWatch,
  toggleWatchMark,
  watchDisplayOrder,
  watchedSessions,
  watchRuntime,
  watchItemIsCurrent,
  type WatchMarkId,
  type WatchedSession,
} from '../sessionWatch'
import WatchStatusBadge from './WatchStatusBadge.vue'

const collapsed = ref(false)

const items = computed(() =>
  watchDisplayOrder(watchedSessions.value).map((item) => ({
    ...item,
    runtime: watchRuntime.value[item.id],
    status: watchRuntime.value[item.id]?.status ?? 'idle',
  })),
)

// —— 右键菜单：给关注项打预设标记（仿 FileExplorerView 的 fixed 浮层模式）——
const watchCtx = ref<{ x: number; y: number; itemId: string } | null>(null)
const watchCtxEl = ref<HTMLElement | null>(null)
const ctxItem = computed(() =>
  watchCtx.value ? watchedSessions.value.find((i) => i.id === watchCtx.value?.itemId) : undefined,
)

function markLabel(id: WatchMarkId): string {
  return t(`watch.mark.${id}`)
}

function openWatchCtx(item: WatchedSession, e: MouseEvent) {
  if (editingId.value === item.id) return
  watchCtx.value = { x: e.clientX, y: e.clientY, itemId: item.id }
}

function pickMark(mark: WatchMarkId) {
  if (!watchCtx.value) return
  toggleWatchMark(watchCtx.value.itemId, mark)
}

function closeWatchCtx() {
  watchCtx.value = null
}

function onWatchDocClick(e: MouseEvent) {
  if (watchCtx.value && !watchCtxEl.value?.contains(e.target as Node)) closeWatchCtx()
}
onMounted(() => document.addEventListener('click', onWatchDocClick))
onUnmounted(() => document.removeEventListener('click', onWatchDocClick))

const editingId = ref<string | null>(null)
const editValue = ref('')
const editInput = ref<HTMLInputElement | null>(null)

function toggleCollapsed() {
  collapsed.value = !collapsed.value
}

// —— 拖拽排序（pointer + 幽灵行跟手，sortablejs 同款套路）——
// 不用 HTML5 DnD：Tauri 的 WKWebView 默认开启原生文件拖放拦截（dragDropEnabled），
// DOM 的 drop 事件会被吞掉（拖得动、松手不生效）。流畅性三原则（成熟列表拖拽的通用做法）：
//   1. 矩形只量一次（drag start / 每次交换后），move 期间零 DOM 读 → 无强制重排；
//   2. 幽灵行用 transform 移动（合成层，不触发布局），pointermove 用 rAF 合帧；
//   3. 越线交换只改数据不落盘，松手才 persist。
const dragId = ref<string | null>(null)
let dragPointerId: number | null = null
let ghost: HTMLElement | null = null
let dragStartClientY = 0
let lastClientY = 0
/** 拖拽开始 / 每次交换后量一次的行矩形（视觉坐标，DOM 顺序 = 当前显示顺序）。 */
let rowRects: Array<{ id: string; top: number; bottom: number }> = []
let rectsDirty = false
let moveRaf = 0
let zoom = 1

function bodyZoom(): number {
  const z = parseFloat(getComputedStyle(document.body).zoom || '1')
  return Number.isFinite(z) && z > 0 ? z : 1
}

function measureRows() {
  const list = listEl.value
  rowRects = list
    ? Array.from(list.querySelectorAll<HTMLLIElement>('.sidebar-watch-row')).map((row) => {
        const rect = row.getBoundingClientRect()
        return { id: row.dataset.id ?? '', top: rect.top, bottom: rect.bottom }
      })
    : []
  rectsDirty = false
}

/** 目标插入位置：指针越过哪一行（跳过自己）中线，就插到那一行。纯缓存数学，零 DOM 读。 */
function targetIndexAt(clientY: number): number {
  let target = rowRects.length - 1
  for (let i = 0; i < rowRects.length; i++) {
    if (rowRects[i].id === dragId.value) continue
    if (clientY < (rowRects[i].top + rowRects[i].bottom) / 2) {
      target = i
      break
    }
  }
  return target
}

function applyReorderAt(clientY: number) {
  if (dragId.value == null) return
  const target = targetIndexAt(clientY)
  const ids = items.value.map((item) => item.id)
  const from = ids.indexOf(dragId.value)
  if (from < 0 || target === from) return
  ids.splice(from, 1)
  ids.splice(from < target ? target - 1 : target, 0, dragId.value)
  reorderWatch(ids, false)
  // 行在 DOM 里换位了：矩形缓存失效，下一帧先重测。
  rectsDirty = true
}

function processFrame() {
  moveRaf = 0
  if (dragId.value == null) return
  if (ghost) {
    // 幽灵行跟手：fixed 坐标在 zoom 过的 body 里，transform 值 / zoom 抵消。
    ghost.style.transform = `translate3d(0, ${(lastClientY - dragStartClientY) / zoom}px, 0)`
  }
  if (rectsDirty) measureRows()
  applyReorderAt(lastClientY)
}

function onGripMove(e: PointerEvent) {
  if (dragId.value == null || e.pointerId !== dragPointerId) return
  lastClientY = e.clientY
  if (moveRaf) return
  moveRaf = requestAnimationFrame(processFrame)
}

function finishDrag() {
  if (moveRaf) {
    cancelAnimationFrame(moveRaf)
    moveRaf = 0
  }
  if (dragId.value != null) {
    // 松手这一刻按最后指针位置排定并落盘（幂等）。
    if (rectsDirty) measureRows()
    const target = targetIndexAt(lastClientY)
    const ids = items.value.map((item) => item.id)
    const from = ids.indexOf(dragId.value)
    if (from >= 0 && target !== from) {
      ids.splice(from, 1)
      ids.splice(from < target ? target - 1 : target, 0, dragId.value)
    }
    reorderWatch(ids, true)
  }
  dragPointerId = null
  dragId.value = null
  ghost?.remove()
  ghost = null
  rowRects = []
  window.removeEventListener('pointerup', onWindowUp)
  window.removeEventListener('pointercancel', onWindowUp)
}

/** capture 丢失（快速拖出、系统打断）时窗口级兜底收尾。 */
function onWindowUp() {
  if (dragId.value == null) return
  finishDrag()
}

function onGripDown(item: WatchedSession, e: PointerEvent) {
  if (editingId.value != null) return
  e.preventDefault()
  const row = (e.currentTarget as HTMLElement).closest('li')
  if (!row) return
  try {
    ;(e.currentTarget as HTMLElement).setPointerCapture(e.pointerId)
  } catch {
    /* jsdom / 旧实现没有 pointer capture：不阻塞拖拽，事件照常冒泡到手柄 */
  }
  dragPointerId = e.pointerId
  dragStartClientY = e.clientY
  lastClientY = e.clientY
  zoom = bodyZoom()
  const rect = row.getBoundingClientRect()
  // 幽灵行定位一次（/ zoom 抵消 body 缩放），此后只动 transform。
  ghost = row.cloneNode(true) as HTMLElement
  ghost.classList.add('sidebar-watch-ghost')
  ghost.style.width = rect.width / zoom + 'px'
  ghost.style.left = rect.left / zoom + 'px'
  ghost.style.top = rect.top / zoom + 'px'
  document.body.appendChild(ghost)
  dragId.value = item.id
  measureRows()
  window.addEventListener('pointerup', onWindowUp)
  window.addEventListener('pointercancel', onWindowUp)
}

function onGripUp(e: PointerEvent) {
  if (e.pointerId !== dragPointerId) return
  finishDrag()
}

// —— 面板高度可拉伸：底部手柄向下拖 → 列表 max-height 增大（localStorage 持久化）——
const HEIGHT_KEY = 'watch.panelHeight'
const listEl = ref<HTMLUListElement | null>(null)
const listMaxHeight = ref<number | null>(loadHeight())

function loadHeight(): number | null {
  try {
    const v = Number(localStorage.getItem(HEIGHT_KEY))
    return Number.isFinite(v) && v > 0 ? v : null
  } catch {
    return null
  }
}

function persistHeight(v: number) {
  try {
    localStorage.setItem(HEIGHT_KEY, String(v))
  } catch {
    /* 配额满 / 隐私模式：丢了只是下次回默认 */
  }
}

let resizeStartY = 0
let resizeStartHeight = 0

function onResizeStart(e: PointerEvent) {
  if (!listEl.value) return
  e.preventDefault()
  resizeStartY = e.clientY
  // 从「当前实际高度」起步：没手动调过时先量自然高度，拖一下就从那里继续。
  resizeStartHeight =
    listMaxHeight.value ?? Math.min(listEl.value.scrollHeight, listEl.value.offsetHeight)
  listMaxHeight.value = resizeStartHeight
  window.addEventListener('pointermove', onResizeMove)
  window.addEventListener('pointerup', onResizeEnd)
}

function onResizeMove(e: PointerEvent) {
  const next = Math.round(resizeStartHeight + (e.clientY - resizeStartY))
  listMaxHeight.value = Math.min(720, Math.max(72, next))
}

function onResizeEnd() {
  window.removeEventListener('pointermove', onResizeMove)
  window.removeEventListener('pointerup', onResizeEnd)
  if (listMaxHeight.value != null) persistHeight(listMaxHeight.value)
}

onMounted(() => {
  if (listMaxHeight.value != null) nextTick(() => {
    // 高度上限恢复后若内容更矮，锁一个更贴近内容的值，避免拖手柄悬空太远。
    const el = listEl.value
    if (!el || listMaxHeight.value == null) return
    if (el.scrollHeight < listMaxHeight.value) listMaxHeight.value = el.scrollHeight
  })
})
onUnmounted(() => {
  window.removeEventListener('pointermove', onResizeMove)
  window.removeEventListener('pointerup', onResizeEnd)
  window.removeEventListener('pointerup', onWindowUp)
  window.removeEventListener('pointercancel', onWindowUp)
  ghost?.remove()
  ghost = null
})

function startRename(item: WatchedSession) {
  editingId.value = item.id
  editValue.value = item.title || shortName(item.path)
  nextTick(() => {
    editInput.value?.focus()
    editInput.value?.select()
  })
}

function commitRename() {
  if (editingId.value != null) {
    renameWatchTitle(editingId.value, editValue.value)
  }
  editingId.value = null
  editValue.value = ''
}

function cancelRename() {
  editingId.value = null
  editValue.value = ''
}

const emit = defineEmits<{
  open: [item: WatchedSession]
}>()

function openItem(item: WatchedSession) {
  emit('open', item)
}
</script>

<template>
  <section v-if="items.length" class="sidebar-watch">
    <button
      type="button"
      class="sidebar-watch-head"
      :aria-expanded="!collapsed"
      @click="toggleCollapsed"
    >
      <span class="sidebar-watch-title">{{ t('watch.sidebar.title', { n: items.length }) }}</span>
      <svg
        viewBox="0 0 16 16"
        width="12"
        height="12"
        fill="currentColor"
        class="sidebar-watch-chevron"
        :class="{ collapsed }"
        aria-hidden="true"
      >
        <path
          d="M5.5 3.5L10.5 8 5.5 12.5"
          stroke="currentColor"
          stroke-width="1.5"
          fill="none"
          stroke-linecap="round"
          stroke-linejoin="round"
        />
      </svg>
    </button>
    <ul
      v-if="!collapsed"
      ref="listEl"
      class="sidebar-watch-list"
      :style="listMaxHeight != null ? { maxHeight: listMaxHeight + 'px' } : undefined"
    >
      <li
        v-for="item in items"
        :key="item.id"
        class="sidebar-watch-row"
        :class="{ renaming: editingId === item.id, current: watchItemIsCurrent(item), dragging: dragId === item.id }"
        :data-id="item.id"
        @contextmenu.prevent="openWatchCtx(item, $event)"
      >
        <template v-if="editingId === item.id">
          <input
            ref="editInput"
            v-model="editValue"
            class="sidebar-watch-rename"
            type="text"
            :placeholder="t('watch.action.renamePlaceholder')"
            @keydown.enter.prevent="commitRename"
            @keydown.esc.prevent="cancelRename"
            @blur="commitRename"
          />
        </template>
        <template v-else>
          <span
            class="sidebar-watch-grip"
            :title="t('watch.sidebar.reorder')"
            @pointerdown="onGripDown(item, $event)"
            @pointermove="onGripMove"
            @pointerup="onGripUp"
            @pointercancel="onGripUp"
          >
            <IconGripVertical />
          </span>
          <button
            type="button"
            class="sidebar-watch-open"
            v-tooltip="item.title"
            @click="openItem(item)"
          >
            {{ shortName(item.title || item.path) }}
          </button>
          <span class="sidebar-watch-marks">
            <span
              v-for="m in WATCH_MARKS.filter((mk) => item.marks?.includes(mk.id))"
              :key="m.id"
              class="sidebar-watch-mark-dot"
              :style="{ background: m.color }"
              :title="markLabel(m.id)"
            ></span>
          </span>
          <span v-if="watchItemIsCurrent(item)" class="sidebar-watch-current">
            {{ t('watch.viewing') }}
          </span>
          <button
            type="button"
            class="icon-btn sidebar-watch-rename-btn"
            v-tooltip="t('watch.action.rename')"
            @click.stop="startRename(item)"
          >
            <IconPencil />
          </button>
          <button
            type="button"
            class="icon-btn sidebar-watch-unwatch-btn"
            v-tooltip="t('watch.action.unfollow')"
            @click.stop="removeWatch(item.id)"
          >
            <IconClose />
          </button>
          <WatchStatusBadge :status="item.status" />
        </template>
      </li>
    </ul>
    <!-- 高度拉伸手柄（展开时显示） -->
    <div
      v-if="!collapsed"
      class="sidebar-watch-resize"
      :title="t('watch.sidebar.resize')"
      @pointerdown="onResizeStart"
    ></div>
    <!-- 右键打标记浮层（position:fixed 跟随光标，点外部关闭） -->
    <div
      v-if="watchCtx"
      ref="watchCtxEl"
      class="watch-ctx-menu"
      :style="{ left: watchCtx.x + 'px', top: watchCtx.y + 'px' }"
    >
      <div class="watch-ctx-title">{{ t('watch.mark.menu') }}</div>
      <button
        v-for="m in WATCH_MARKS"
        :key="m.id"
        type="button"
        class="watch-ctx-item"
        @click="pickMark(m.id)"
      >
        <span class="watch-ctx-dot" :style="{ background: m.color }"></span>
        <span class="watch-ctx-label">{{ markLabel(m.id) }}</span>
        <span class="watch-ctx-check" :class="{ on: ctxItem?.marks?.includes(m.id) }">
          <svg viewBox="0 0 16 16" width="12" height="12" fill="none" aria-hidden="true">
            <path d="M3.5 8.5L6.5 11.5L12.5 4.5" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" />
          </svg>
        </span>
      </button>
    </div>
  </section>
</template>
