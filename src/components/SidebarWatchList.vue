<script setup lang="ts">
import { computed, nextTick, ref } from 'vue'
import { t } from '../i18n'
import { shortName } from '../format'
import { IconClose, IconPencil } from './icons'
import {
  removeWatch,
  renameWatchTitle,
  watchedSessions,
  watchRuntime,
  watchItemIsCurrent,
  type WatchedSession,
} from '../sessionWatch'
import WatchStatusBadge from './WatchStatusBadge.vue'

const collapsed = ref(false)

const items = computed(() =>
  [...watchedSessions.value]
    .map((item) => ({
      ...item,
      runtime: watchRuntime.value[item.id],
      status: watchRuntime.value[item.id]?.status ?? 'idle',
    }))
    .sort((left, right) => right.createdAt - left.createdAt),
)

const editingId = ref<string | null>(null)
const editValue = ref('')
const editInput = ref<HTMLInputElement | null>(null)

function toggleCollapsed() {
  collapsed.value = !collapsed.value
}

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
    <ul v-if="!collapsed" class="sidebar-watch-list">
      <li
        v-for="item in items"
        :key="item.id"
        class="sidebar-watch-row"
        :class="{ renaming: editingId === item.id, current: watchItemIsCurrent(item) }"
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
          <button
            type="button"
            class="sidebar-watch-open"
            v-tooltip="item.title"
            @click="openItem(item)"
          >
            {{ shortName(item.title || item.path) }}
          </button>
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
  </section>
</template>
