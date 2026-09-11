import { beforeEach, describe, expect, it, vi } from 'vitest'
import { mount, type VueWrapper } from '@vue/test-utils'
import { nextTick } from 'vue'
import SidebarWatchList from '../../src/components/SidebarWatchList.vue'
import { vTooltip } from '../../src/tooltip'
import { setLang } from '../../src/settings'
import * as sw from '../../src/sessionWatch'

beforeEach(() => {
  setLang('en')
  resetSessionWatchForTests()
  // jsdom 没有实现 pointer capture：直接补一个桩（真实 WKWebView 有原生实现）。
  if (!('setPointerCapture' in HTMLElement.prototype)) {
    Object.defineProperty(HTMLElement.prototype, 'setPointerCapture', { value: () => {} })
  } else {
    vi.spyOn(HTMLElement.prototype, 'setPointerCapture').mockImplementation(() => {})
  }
  // jsdom 没有布局：.sidebar-watch-row 的 gBCR 按**当前 DOM 顺序**动态返回
  // （top = i*20, height = 20），重排后重测才拿得到新位置；其余元素返回零矩形。
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    const el = this as HTMLElement
    const list = el.closest('.sidebar-watch-list')
    if (el.classList.contains('sidebar-watch-row') && list) {
      const i = Array.from(list.querySelectorAll('.sidebar-watch-row')).indexOf(el)
      const top = i < 0 ? 0 : i * 20
      return { x: 0, y: top, top, left: 0, right: 100, bottom: top + 20, width: 100, height: 20, toJSON: () => ({}) } as DOMRect
    }
    return { x: 0, y: 0, top: 0, left: 0, right: 0, bottom: 0, width: 0, height: 0, toJSON: () => ({}) } as DOMRect
  })
})

afterEach(() => {
  vi.restoreAllMocks()
})

function resetSessionWatchForTests() {
  sw.resetSessionWatchForTests()
}

function seed() {
  sw.toggleWatch({ agent: 'claude', hostId: null, path: '/a', projectKey: 'p', title: 'A' })
  sw.toggleWatch({ agent: 'claude', hostId: null, path: '/b', projectKey: 'p', title: 'B' })
  sw.toggleWatch({ agent: 'claude', hostId: null, path: '/c', projectKey: 'p', title: 'C' })
}

function factory(): VueWrapper {
  return mount(SidebarWatchList, {
    global: { directives: { tooltip: vTooltip } },
  })
}

function pointer(el: Element, type: string, clientY: number, pointerId = 1) {
  const evt = new Event(type, { bubbles: true, cancelable: true })
  Object.defineProperty(evt, 'pointerId', { value: pointerId })
  Object.defineProperty(evt, 'clientY', { value: clientY })
  el.dispatchEvent(evt)
}

function titles(wrapper: VueWrapper) {
  return wrapper.findAll('.sidebar-watch-row .sidebar-watch-open').map(r => r.text())
}

async function frame() {
  await new Promise(r => requestAnimationFrame(r))
  await nextTick()
}

describe('SidebarWatchList drag reorder', () => {
  it('reorders live during pointer drag from the grip and persists the order', async () => {
    seed()
    const reorderSpy = vi.spyOn(sw, 'reorderWatch')
    const wrapper = factory()
    expect(titles(wrapper)).toEqual(['C', 'B', 'A'])

    const gripA = wrapper.findAll('.sidebar-watch-row')[2].element.querySelector('.sidebar-watch-grip')!
    pointer(gripA, 'pointerdown', 45)
    await frame()
    pointer(gripA, 'pointermove', 2)
    await frame()
    expect(titles(wrapper)).toEqual(['A', 'C', 'B'])
    // 拖拽中的交换不落盘。
    const persistCalls = reorderSpy.mock.calls.filter(([, persist]) => persist !== false)
    expect(persistCalls).toHaveLength(0)

    pointer(gripA, 'pointerup', 2)
    await nextTick()
    expect(titles(wrapper)).toEqual(['A', 'C', 'B'])
    // 松手落盘一次。
    expect(reorderSpy.mock.calls.filter(([, persist]) => persist !== false)).toHaveLength(1)

    // 持久化：重挂载后顺序仍在。
    const wrapper2 = factory()
    expect(titles(wrapper2)).toEqual(['A', 'C', 'B'])
  })
})
