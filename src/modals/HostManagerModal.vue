<script setup lang="ts">
import { onMounted, ref } from 'vue'
import type { Host, TailscaleDevice } from '../types'
import { t } from '../i18n'
import * as api from '../api'
import { activeHostId, refreshHosts } from '../hostState'

const props = defineProps<{
  show: boolean
}>()

const emit = defineEmits<{
  (e: 'close'): void
  (e: 'switch-host', id: string | null): void
}>()

const hosts = ref<Host[]>([])
const editing = ref<Host | null>(null)
const isNew = ref(false)
const error = ref('')
const okMsg = ref('')

// ---- Tailscale 设备扫描 ----
const tsDevices = ref<TailscaleDevice[]>([])
const tsUsername = ref('')
const tsScanning = ref(false)
const tsScanned = ref(false)
const tsError = ref('')

async function scanTailscale() {
  tsError.value = ''
  tsScanning.value = true
  try {
    const result = await api.tailscaleScan()
    tsDevices.value = result.devices
    tsUsername.value = result.localUsername
    tsScanned.value = true
  } catch (e) {
    tsError.value = String(e)
  } finally {
    tsScanning.value = false
  }
}

async function addFromTailscale(d: TailscaleDevice) {
  error.value = ''
  okMsg.value = ''
  const name = d.hostName || d.dnsName
  const user = d.probedUsername || tsUsername.value
  const host: Host = {
    id: `${name.toLowerCase().replace(/[^a-z0-9-]+/g, '-')}-${Date.now()}`,
    name,
    group: 'Tailscale',
    sshTarget: user ? `${user}@${d.dnsName || d.ip}` : (d.dnsName || d.ip),
    port: null,
    agents: [],
    lastSeen: 0,
  }
  try {
    await api.hostSave(host)
    await refreshHosts()
    emit('switch-host', host.id)
    emit('close')
  } catch (e) {
    error.value = t('host.error.save', { err: String(e) })
  }
}

function blankHost(): Host {
  return {
    id: '',
    name: '',
    group: '',
    sshTarget: '',
    port: null,
    agents: [],
    lastSeen: 0,
  }
}

function load() {
  api
    .hostList()
    .then((list) => {
      hosts.value = list
      refreshHosts()
    })
    .catch((e) => (error.value = String(e)))
}

onMounted(load)

function startAdd() {
  editing.value = { ...blankHost() }
  isNew.value = true
  error.value = ''
  okMsg.value = ''
}

function startEdit(h: Host) {
  editing.value = { ...h, port: h.port ?? null }
  isNew.value = false
  error.value = ''
  okMsg.value = ''
}

function cancelEdit() {
  editing.value = null
  error.value = ''
  okMsg.value = ''
}

async function save() {
  if (!editing.value) return
  error.value = ''
  okMsg.value = ''
  const h = editing.value
  if (!h.name.trim() || !h.sshTarget.trim()) {
    error.value = 'Name and SSH target are required'
    return
  }
  try {
    const list = await api.hostSave({
      ...h,
      id: h.id || `${h.name.trim().toLowerCase().replace(/[^a-z0-9-]+/g, '-')}-${Date.now()}`,
      port: h.port && h.port > 0 ? h.port : null,
    })
    hosts.value = list
    refreshHosts()
    editing.value = null
  } catch (e) {
    error.value = t('host.error.save', { err: String(e) })
  }
}

async function removeHost(h: Host) {
  if (!window.confirm(t('host.confirmDelete', { name: h.name }))) return
  error.value = ''
  okMsg.value = ''
  try {
    const list = await api.hostRemove(h.id)
    hosts.value = list
    refreshHosts()
    if (activeHostId.value === h.id) emit('switch-host', null)
  } catch (e) {
    error.value = String(e)
  }
}

/** 连接 + 立即切换为该主机（实际连接由 App.switchHost → setActiveHost 完成）。 */
function connectAndUse(h: Host) {
  emit('switch-host', h.id)
  emit('close')
}
</script>

<template>
  <Transition name="fade">
    <div v-if="show" class="app-overlay" @click.self="emit('close')" @keydown.esc="emit('close')">
      <div class="modal host-modal">
        <h3>{{ t('host.manage') }}</h3>

        <div v-if="okMsg" class="host-ok">{{ okMsg }}</div>
        <div v-if="error" class="host-error">{{ error }}</div>

        <div v-if="hosts.length === 0" class="host-empty">
          {{ t('host.hostCount', { count: 0 }) }}
        </div>

        <div class="host-list">
          <div v-for="h in hosts" :key="h.id" class="host-item">
            <div class="host-item-main">
              <div class="host-item-title">
                <span class="host-item-name">{{ h.name }}</span>
                <span class="host-item-group" v-if="h.group">{{ h.group }}</span>
                <span
                  class="host-item-status"
                  :class="activeHostId === h.id ? 'on' : 'off'"
                >
                  {{ activeHostId === h.id ? t('host.connected') : t('host.disconnected') }}
                </span>
              </div>
              <div class="host-item-meta">{{ h.sshTarget }}{{ h.port ? `:${h.port}` : '' }}</div>
              <div class="host-item-meta" v-if="h.agents.length">
                {{ t('host.agents', { agents: h.agents.join(', ') }) }}
              </div>
            </div>
            <div class="host-item-actions">
              <button class="btn primary" @click="connectAndUse(h)">
                {{ activeHostId === h.id ? t('host.connected') : t('host.connect') }}
              </button>
              <button class="btn" @click="startEdit(h)">{{ t('host.edit') }}</button>
              <button class="btn danger" @click="removeHost(h)">{{ t('host.delete') }}</button>
            </div>
          </div>
        </div>

        <div class="ts-scan">
          <div class="ts-scan-head">
            <button class="btn" :disabled="tsScanning" @click="scanTailscale">
              {{ tsScanning ? '…' : t('host.scanTailscale') }}
            </button>
            <span class="ts-scan-hint">{{ t('host.tailscaleHint') }}</span>
          </div>
          <div v-if="tsError" class="host-error">{{ tsError }}</div>
          <div v-if="tsDevices.length" class="host-list ts-list">
            <div v-for="d in tsDevices" :key="d.dnsName || d.ip" class="host-item">
              <div class="host-item-main">
                <div class="host-item-title">
                  <span class="host-item-name">{{ d.hostName }}</span>
                  <span class="host-item-group">{{ d.os }}</span>
                  <span
                    class="host-item-status"
                    :class="d.online && d.sshReady ? 'on' : d.online ? 'warn' : ''"
                  >
                    {{ !d.online ? t('host.tailscaleOffline') : d.sshReady ? t('host.tailscaleReady') : t('host.tailscaleNotReady') }}
                  </span>
                </div>
                <div class="host-item-meta">{{ d.dnsName || d.ip }}</div>
                <div v-if="d.online && !d.sshReady" class="host-item-meta ts-warn-hint">
                  {{ t('host.tailscaleNotReadyHint') }}
                </div>
              </div>
              <div class="host-item-actions">
                <button class="btn primary" :disabled="!d.online" @click="addFromTailscale(d)">
                  {{ t('host.tailscaleAdd') }}
                </button>
              </div>
            </div>
          </div>
          <div v-else-if="tsScanned && !tsScanning" class="host-empty">
            {{ t('host.tailscaleNoDevices') }}
          </div>
        </div>

        <div v-if="editing" class="host-form">
          <h4>{{ isNew ? t('host.add') : t('host.edit') }}</h4>
          <label>
            <span>{{ t('host.name') }}</span>
            <input v-model="editing.name" type="text" />
          </label>
          <label>
            <span>{{ t('host.group') }}</span>
            <input v-model="editing.group" type="text" />
          </label>
          <label>
            <span>{{ t('host.sshTarget') }}</span>
            <input v-model="editing.sshTarget" type="text" placeholder="user@host / alias" />
          </label>
          <label>
            <span>{{ t('host.port') }}</span>
            <input v-model.number="editing.port" type="number" min="1" max="65535" />
          </label>
          <div class="modal-actions">
            <button class="btn" @click="cancelEdit">{{ t('host.cancel') }}</button>
            <button class="btn primary" @click="save">{{ t('host.save') }}</button>
          </div>
        </div>

        <div class="modal-actions">
          <button class="btn primary" @click="startAdd">{{ t('host.add') }}</button>
          <button class="btn" @click="emit('close')">{{ t('host.cancel') }}</button>
        </div>
      </div>
    </div>
  </Transition>
</template>
