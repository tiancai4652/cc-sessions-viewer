import { ref, shallowRef } from 'vue'
import type { Host } from './types'
import * as api from './api'

/**
 * 远程主机状态。
 *
 * `activeHostId` 为当前选中的主机 id（null = 本机）。api.ts 的会话命令会
 * 自动读取它并透传给后端 —— 现有调用点（App.vue 等）零改动，切主机即切换数据源。
 */
export const activeHostId = ref<string | null>(null)

/** 已配置的主机列表（hosts.json 全量）。 */
export const hosts = shallowRef<Host[]>([])

/** 当前选中主机对应的完整记录；未连接时为 null。 */
export const activeHost = shallowRef<Host | null>(null)

/** 刷新已配置主机列表。 */
export async function refreshHosts(): Promise<void> {
  try {
    hosts.value = await api.hostList()
  } catch {
    hosts.value = []
  }
}

/** 切换到某台主机（null = 本机）。成功返回 null，失败返回错误信息。 */
export async function setActiveHost(id: string | null): Promise<string | null> {
  if (id === null) {
    activeHostId.value = null
    activeHost.value = null
    return null
  }
  const h = hosts.value.find((x) => x.id === id)
  if (!h) return 'Host not found'
  // 未连接则先连接（ping + 发现 agent）。
  if (!activeHost.value || activeHost.value.id !== id) {
    try {
      const result = await api.hostConnect(id)
      activeHost.value = { ...h, agents: result.agents }
    } catch (e) {
      return String(e)
    }
  }
  activeHostId.value = id
  return null
}

/** 断开当前主机（回到本机）。 */
export function clearActiveHost(): void {
  if (activeHostId.value) api.hostDisconnect(activeHostId.value).catch(() => {})
  activeHostId.value = null
  activeHost.value = null
}

/** 应用退出前断开所有连接。 */
export function disconnectAllHosts(): void {
  if (activeHostId.value) api.hostDisconnect(activeHostId.value).catch(() => {})
}
