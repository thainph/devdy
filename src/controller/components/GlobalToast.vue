<script setup lang="ts">
/**
 * App-level toast host — displayed on every tab, just below the ControllerHeader.
 * Shows `notice` messages (permission results, host errors) in a glass-style
 * banner. Auto-dismisses after TOAST_MS; the user can also dismiss manually.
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
    enter-from-class="opacity-0 -translate-y-1"
    enter-to-class="opacity-100 translate-y-0"
    leave-active-class="transition-all duration-150 ease-in"
    leave-from-class="opacity-100 translate-y-0"
    leave-to-class="opacity-0 -translate-y-1"
  >
    <div
      v-if="visible && notice"
      role="status"
      aria-live="polite"
      class="mx-2 mt-1.5 mb-0.5 flex items-center gap-2 rounded-xl px-3 py-2 text-sm
             bg-card/80 backdrop-blur-md border border-border shadow-sm text-foreground"
    >
      <span class="flex-1 min-w-0 leading-snug">{{ notice }}</span>
      <button
        v-if="onRetry"
        type="button"
        class="shrink-0 text-xs font-medium text-primary underline-offset-2 hover:underline"
        @click="retry"
      >
        {{ t('controller.data.retry') }}
      </button>
      <button
        v-else-if="actionLabel"
        type="button"
        class="shrink-0 text-xs font-medium text-primary underline-offset-2 hover:underline"
        @click="runAction"
      >
        {{ actionLabel }}
      </button>
      <button
        type="button"
        :aria-label="t('controller.data.dismiss')"
        class="shrink-0 rounded p-0.5 text-subtle-foreground hover:text-foreground transition-colors"
        @click="dismiss"
      >
        <X class="h-3.5 w-3.5" :stroke-width="2" />
      </button>
    </div>
  </Transition>
</template>
