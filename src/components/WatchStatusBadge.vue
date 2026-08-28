<script setup lang="ts">
import { computed } from 'vue'
import { t } from '../i18n'
import type { WatchStatus } from '../sessionWatch'

const props = defineProps<{ status: WatchStatus }>()

const label = computed(() => t(`watch.status.${props.status}`))
</script>

<template>
  <span
    class="watch-badge"
    :class="[`watch-badge--${status}`]"
    v-tooltip="label"
  >
    <span v-if="status === 'working'" class="watch-badge-dots" aria-hidden="true">
      <i /><i /><i />
    </span>
    <span class="watch-badge-label">{{ label }}</span>
  </span>
</template>
