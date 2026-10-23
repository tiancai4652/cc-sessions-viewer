<script setup lang="ts">
import { nextTick, ref, watch } from 'vue'
import { t } from '../i18n'

const props = defineProps<{
  show: boolean
  title: string
  message: string
  okText: string
  danger: boolean
  altText?: string
  /** 非空时要求输入该确认词才能点确认 —— 用于不可撤销操作。 */
  confirmPhrase?: string
  /** 取消按钮的文案。默认「取消」；告知类弹窗用「知道了」这种更贴切的说法。 */
  cancelText?: string
  /**
   * 纯告知：只留一个「知道了」，不给「取消」。
   *
   * 没有可撤销的动作时给「取消」是在撒谎 —— 用户会以为刚才那件事还能收回，而这个框
   * 其实只是在解释「为什么点不动」。
   */
  acknowledge?: boolean
  /**
   * 点遮罩能不能关掉。默认能。
   *
   * 一次性的数据丢失警告要传 false：关掉就等于「已阅」并立刻执行删除，一次误点
   * （比如窗口切到前台时那下）就把唯一一次提醒吃掉了，用户根本没看清。
   */
  dismissable?: boolean
}>()

const emit = defineEmits<{
  (e: 'confirm'): void
  (e: 'cancel'): void
  (e: 'alt'): void
}>()

const confirmBtn = ref<HTMLButtonElement>()
const phraseInput = ref<HTMLInputElement>()
const phrase = ref('')

// 打开时聚焦主按钮：让 Enter 直接确认、Tab 到其它按钮，键盘全程可操作。
// 需要输入确认词时改聚焦输入框。
watch(
  () => props.show,
  (open) => {
    if (open) {
      phrase.value = ''
      void nextTick(() => {
        if (props.confirmPhrase) phraseInput.value?.focus()
        else confirmBtn.value?.focus()
      })
    }
  },
)

function onKeydown(e: KeyboardEvent) {
  if (e.key === 'Escape') {
    // dismissable=false 的一次性警告（如回收站清理告知）必须点按钮，esc 不算数。
    if (props.dismissable === false) return
    e.preventDefault()
    emit('cancel')
    return
  }
  // Enter 全局确认；但焦点在按钮 / 输入框上时交给控件原生行为（按钮会自己触发 click），
  // 避免按一下同时触发 cancel+confirm。
  if (e.key === 'Enter') {
    const tag = (e.target as HTMLElement | null)?.tagName
    if (tag === 'BUTTON' || tag === 'TEXTAREA' || tag === 'INPUT') return
    e.preventDefault()
    emit('confirm')
  }
}
</script>

<template>
  <Transition name="fade">
    <div
      v-if="show"
      class="app-overlay app-overlay-confirm"
      @click.self="dismissable === false || emit('cancel')"
      @keydown="onKeydown"
    >
      <div class="modal">
        <h3>{{ title }}</h3>
        <p>{{ message }}</p>
        <div v-if="confirmPhrase" class="confirm-phrase">
          <label for="confirm-phrase-input">
            {{ t('dialog.confirmPhraseHint', { word: confirmPhrase }) }}
          </label>
          <input
            id="confirm-phrase-input"
            ref="phraseInput"
            v-model="phrase"
            type="text"
            :placeholder="confirmPhrase"
            autocomplete="off"
            spellcheck="false"
            @keydown.enter.prevent="phrase === confirmPhrase && emit('confirm')"
          />
        </div>
        <div class="modal-actions">
          <button v-if="!acknowledge" class="btn" @click="emit('cancel')">
            {{ cancelText ?? t('common.cancel') }}
          </button>
          <button
            v-if="altText"
            class="btn danger"
            @click="emit('alt')"
          >
            {{ altText }}
          </button>
          <button
            ref="confirmBtn"
            class="btn"
            :class="danger ? 'danger' : 'primary'"
            :disabled="!!confirmPhrase && phrase !== confirmPhrase"
            @click="emit('confirm')"
          >
            {{ okText }}
          </button>
        </div>
      </div>
    </div>
  </Transition>
</template>

