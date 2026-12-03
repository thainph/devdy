<script setup lang="ts">
/**
 * App-level toast host — displayed on every tab, floating just above the tab
 * bar over the content (it never pushes the list around). Mount it inside the
 * positioned content area. Shows `notice` messages (permission results, host
 * errors) in a glass-style banner. Auto-dismisses after TOAST_MS; the user can
 * also dismiss manually.
 * An optional `onRetry` callback shows a "Retry" action button; a custom one
 * (`actionLabel` + the `action` event) does the same with another label (Undo).
 * `persistent` turns the auto-dismiss off: the owner clears `notice` itself.
 */
import { ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { X } from 'lucide-vue-next'

const props = defineProps<{
  notice: string | null
  onRetry?: (() => void) | null
  /** A custom action button; tapping it emits `action`, then dismisses. */
  actionLabel?: string | null
  /** No auto-dismiss: the owner's own timer clears `notice`. */
  persistent?: boolean
}>()

const emit = defineEmits<{ clear: []; action: [] }>()

const { t } = useI18n()

const TOAST_MS = 4_500
let dismissTimer: ReturnType<typeof setTimeout> | null = null

const visible = ref(false)

watch(
  () => props.notice,
  (msg) => {
    if (dismissTimer !== null) {
      clearTimeout(dismissTimer)
      dismissTimer = null
    }
    if (msg) {
      visible.value = true
      if (props.persistent) return
      dismissTimer = setTimeout(() => {
        visible.value = false
        emit('clear')
        dismissTimer = null
      }, TOAST_MS)
    } else {
      visible.value = false
    }
  },
)

function dismiss(): void {
  if (dismissTimer !== null) {
    clearTimeout(dismissTimer)
    dismissTimer = null
  }
  visible.value = false
  emit('clear')
}

function retry(): void {
  props.onRetry?.()
  dismiss()
}

function runAction(): void {
  emit('action')
  dismiss()
}
</script>

<template>
  <Transition
    enter-active-class="transition-all duration-200 ease-out"
    enter-from-class="opacity-0 translate-y-2"
    enter-to-class="opacity-100 translate-y-0"
    leave-active-class="transition-all duration-150 ease-in"
    leave-from-class="opacity-100 translate-y-0"
    leave-to-class="opacity-0 translate-y-2"
  >
    <div
      v-if="visible && notice"
      role="status"
      aria-live="polite"
      class="ctl-toast absolute inset-x-2 bottom-2 z-30 flex min-h-12 items-center gap-1 rounded-2xl py-0.5 pl-3.5 pr-0.5 text-sm
             bg-popover/95 border border-border shadow-lg text-popover-foreground"
    >
      <span class="min-w-0 flex-1 py-2 leading-snug">{{ notice }}</span>
      <button
        v-if="onRetry"
        type="button"
        class="h-11 shrink-0 rounded-full px-2.5 text-sm font-medium text-primary hover:bg-accent cursor-pointer"
        @click="retry"
      >
        {{ t('controller.data.retry') }}
      </button>
      <button
        v-else-if="actionLabel"
        type="button"
        class="h-11 shrink-0 rounded-full px-2.5 text-sm font-medium text-primary hover:bg-accent cursor-pointer"
        @click="runAction"
      >
        {{ actionLabel }}
      </button>
      <button
        type="button"
        :aria-label="t('controller.data.dismiss')"
        class="inline-flex h-11 w-11 shrink-0 items-center justify-center rounded-full text-subtle-foreground hover:bg-accent hover:text-foreground transition-colors cursor-pointer"
        @click="dismiss"
      >
        <X class="h-4 w-4" :stroke-width="2" />
      </button>
    </div>
  </Transition>
</template>
