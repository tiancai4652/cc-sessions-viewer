<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { t } from '../i18n'
import * as api from '../api'
import type { RemoteDirEntry } from '../types'

const emit = defineEmits<{
  (e: 'confirm', path: string): void
  (e: 'cancel'): void
}>()

const props = defineProps<{
  show: boolean
}>()

const currentPath = ref('')
const entries = ref<RemoteDirEntry[]>([])
const loading = ref(false)
const error = ref('')

async function load(path: string) {
  loading.value = true
  error.value = ''
  try {
    entries.value = await api.remoteListDir(path)
    currentPath.value = path
  } catch (e) {
    error.value = String(e)
  } finally {
    loading.value = false
  }
}

onMounted(() => load('/'))

function enter(entry: RemoteDirEntry) {
  if (!entry.isDir) return
  const sep = currentPath.value.endsWith('/') ? '' : '/'
  load(`${currentPath.value}${sep}${entry.name}`)
}

function goUp() {
  const p = currentPath.value.replace(/\/+$/, '')
  if (p === '' || p === '/') {
    load('/')
    return
  }
  const parent = p.slice(0, p.lastIndexOf('/'))
  load(parent || '/')
}
</script>

<template>
  <Transition name="fade">
    <div v-if="show" class="app-overlay" @click.self="emit('cancel')">
      <div class="modal host-modal folder-picker">
        <h3>{{ t('sidebar.addFolderRemote') }}</h3>

        <div class="folder-picker-path">
          <span class="folder-picker-label">{{ t('sidebar.addFolderRemoteCurrent') }}</span>
          <span class="folder-picker-value">{{ currentPath || '…' }}</span>
          <button class="btn" @click="goUp">↑</button>
          <button class="btn" @click="load('/')">{{ t('sidebar.addFolderRemoteRoot') }}</button>
        </div>

        <div v-if="error" class="host-error">{{ error }}</div>
        <div v-if="loading" class="host-empty">{{ t('common.loading') }}</div>

        <div v-else class="folder-picker-list">
          <button
            v-for="e in entries"
            :key="e.name"
            class="folder-picker-item"
            :class="{ dir: e.isDir }"
            @click="enter(e)"
          >
            <span class="folder-picker-name">{{ e.isDir ? `${e.name}/` : e.name }}</span>
          </button>
        </div>

        <div class="modal-actions">
          <button class="btn" @click="emit('cancel')">{{ t('common.cancel') }}</button>
          <button class="btn primary" :disabled="!currentPath" @click="emit('confirm', currentPath)">
            {{ t('sidebar.addFolderRemoteAdd') }}
          </button>
        </div>
      </div>
    </div>
  </Transition>
</template>