<script setup lang="ts">
// App-wide toast stack. Mount once in App.vue; content is driven by useToast.
import { useI18n } from 'vue-i18n'
import { useToast, type ToastItem, type ToastVariant } from '@/composables/useToast'
import { CheckCircle2, XCircle, Info, X } from 'lucide-vue-next'
import Button from './Button.vue'

const { t } = useI18n()
const { state, dismiss, pause, resume } = useToast()

// Timers hold while the pointer or keyboard focus is on the stack, so a toast
// never vanishes mid-read.
let hovered = false
let focused = false
function sync() {
  if (hovered || focused) pause()
  else resume()
}
function onEnter() { hovered = true; sync() }
function onLeave() { hovered = false; sync() }
function onFocusIn() { focused = true; sync() }
function onFocusOut(e: FocusEvent) {
  const next = e.relatedTarget as Node | null
  if (next && (e.currentTarget as HTMLElement).contains(next)) return
  focused = false
  sync()
}

// Clicking the body dismisses too — unless the user is selecting text (e.g. to
// copy an error message).
function onToastClick(id: number) {
  if (window.getSelection()?.toString()) return
  dismiss(id)
}

function onAction(item: ToastItem) {
  dismiss(item.id)
  item.action?.run()
}

const ICONS = { success: CheckCircle2, error: XCircle, info: Info }
const TONES: Record<ToastVariant, string> = {
  success: 'text-success',
  error: 'text-destructive',
  info: 'text-primary',
}
</script>

<template>
  <Teleport to="body">
    <div
      class="fixed bottom-4 right-4 z-[100] flex flex-col gap-2 pointer-events-none"
      @mouseenter="onEnter"
      @mouseleave="onLeave"
      @focusin="onFocusIn"
      @focusout="onFocusOut"
    >
      <TransitionGroup
        enter-active-class="transition duration-200 ease-out"
        enter-from-class="opacity-0 translate-y-2"
        enter-to-class="opacity-100 translate-y-0"
        leave-active-class="transition duration-150 ease-in absolute right-0"
        leave-from-class="opacity-100"
        leave-to-class="opacity-0 translate-y-1"
      >
        <div
          v-for="item in state.items"
          :key="item.id"
          class="ui-toast pointer-events-auto flex items-center gap-2 min-w-56 max-w-sm bg-card border border-border rounded-lg shadow-md px-3.5 py-2.5 text-xs cursor-pointer"
          role="status"
          @click="onToastClick(item.id)"
        >
          <component
            :is="ICONS[item.variant]"
            class="h-4 w-4 shrink-0"
            :class="TONES[item.variant]"
            :stroke-width="2"
          />
          <span class="flex-1 text-foreground leading-snug select-text">{{ item.message }}</span>
          <Button v-if="item.action" variant="ghost" size="xs" class="shrink-0 font-semibold text-primary" @click.stop="onAction(item)">
            {{ item.action.label }}
          </Button>
          <Button
            variant="ghost"
            size="icon-xs"
            class="-mr-1.5 shrink-0"
            :title="t('common.close')"
            :aria-label="t('common.close')"
            @click.stop="dismiss(item.id)"
          >
            <X class="h-3.5 w-3.5" :stroke-width="2" />
          </Button>
        </div>
      </TransitionGroup>
    </div>
  </Teleport>
</template>
