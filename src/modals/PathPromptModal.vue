<script setup lang="ts">
import { nextTick, ref, watch } from 'vue'
import { t } from '../i18n'

const props = defineProps<{
  show: boolean
}>()

const emit = defineEmits<{
  (e: 'confirm', path: string): void
  (e: 'cancel'): void
}>()

const path = ref('')
const inputEl = ref<HTMLInputElement>()

watch(
  () => props.show,
  (v) => {
    if (!v) return
    path.value = ''
    nextTick(() => inputEl.value?.focus())
  },
)

function onConfirm() {
  const p = path.value.trim()
  if (!p) return
  emit('confirm', p)
}
</script>

<template>
  <Transition name="fade">
    <div v-if="show" class="app-overlay" @click.self="emit('cancel')">
      <div class="modal rename-modal">
        <h3>{{ t('sidebar.addFolder') }}</h3>
        <p>{{ t('sidebar.addFolderRemoteHint') }}</p>
        <input
          ref="inputEl"
          v-model="path"
          type="text"
          class="rename-input"
          :placeholder="t('sidebar.addFolder')"
          @keydown.enter="onConfirm"
          @keydown.esc="emit('cancel')"
        />
        <div class="modal-actions">
          <button class="btn" @click="emit('cancel')">{{ t('common.cancel') }}</button>
          <button class="btn primary" @click="onConfirm">{{ t('common.ok') }}</button>
        </div>
      </div>
    </div>
  </Transition>
</template>