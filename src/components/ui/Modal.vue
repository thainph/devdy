<script setup lang="ts">
// Shared dialog: dimmed overlay + centered panel, Esc / overlay-click to close,
// optional title + close button + footer. Replaces the hand-rolled
// `fixed inset-0 z-50 …` overlays repeated across the app.
import { computed, ref, toRef, useId, useSlots } from 'vue'
import { useI18n } from 'vue-i18n'
import { X } from 'lucide-vue-next'
import { cn } from '@/lib/utils'
import { useDialogA11y } from '@/composables/useDialogA11y'

const props = withDefaults(defineProps<{
  open: boolean
  title?: string
  size?: 'sm' | 'md' | 'lg' | 'xl' | 'full'
  /** When false, hides the X and disables Esc / overlay-click dismissal. */
  closable?: boolean
  /** When false, clicking the dimmed overlay won't close it (X / Esc still do).
   *  Mirrors Drawer: a stray click must not discard a half-typed edit. */
  dismissOnOverlay?: boolean
  /** Caps panel height and makes the body scroll. */
  scrollBody?: boolean
  /** Suppress the built-in header (the body provides its own). Esc / overlay
   *  dismissal still work when `closable`. */
  hideHeader?: boolean
  /** Accessible name when there's no visible title (e.g. `hideHeader`). */
  ariaLabel?: string
}>(), {
  size: 'md',
  closable: true,
  dismissOnOverlay: true,
  scrollBody: false,
  hideHeader: false,
})

const emit = defineEmits<{ close: []; 'update:open': [value: boolean] }>()
const slots = useSlots()
const { t } = useI18n()
const titleId = useId()
const panel = ref<HTMLElement | null>(null)
const showHeader = computed(() => !props.hideHeader && !!(props.title || slots.header || props.closable))
const labelledBy = computed(() => (showHeader.value && (props.title || slots.header) ? titleId : undefined))

const SIZES = { sm: 'max-w-md', md: 'max-w-lg', lg: 'max-w-2xl', xl: 'max-w-3xl', full: 'max-w-[96vw]' }
const panelClass = computed(() =>
  cn(
    'ui-modal w-full rounded-lg focus:outline-none border border-border/70 bg-popover shadow-2xl shadow-black/30',
    SIZES[props.size],
    props.scrollBody &&
      (props.size === 'full'
        ? 'h-[94vh] flex flex-col overflow-hidden'
        : 'max-h-[80vh] flex flex-col overflow-hidden'),
  ),
)

function close() {
  if (!props.closable) return
  emit('close')
  emit('update:open', false)
}

function onOverlayClick() {
  if (!props.dismissOnOverlay) return
  close()
}

const { onPanelKeydown } = useDialogA11y({ open: toRef(props, 'open'), panel, onEscape: close })
</script>

<template>
  <div
    v-if="open"
    class="ui-backdrop fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4"
    @click.self="onOverlayClick"
  >
    <div
      ref="panel"
      :class="panelClass"
      role="dialog"
      aria-modal="true"
      :aria-labelledby="labelledBy"
      :aria-label="labelledBy ? undefined : (ariaLabel ?? title)"
      tabindex="-1"
      @keydown="onPanelKeydown"
    >
      <!-- Header -->
      <div
        v-if="showHeader"
        class="flex items-center gap-2 border-b border-border px-4 py-3 shrink-0"
      >
        <div :id="titleId" class="contents">
          <slot name="header">
            <h3 class="text-sm font-semibold flex-1">{{ title }}</h3>
          </slot>
        </div>
        <button
          v-if="closable"
          type="button"
          class="flex items-center justify-center h-6 w-6 rounded-md text-muted-foreground hover:text-foreground hover:bg-accent transition-colors cursor-pointer shrink-0 focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          :aria-label="t('common.close')"
          :title="t('common.closeEsc')"
          @click="close"
        >
          <X class="h-4 w-4" :stroke-width="1.75" />
        </button>
      </div>

      <!-- Body -->
      <div :class="scrollBody ? 'flex-1 overflow-auto min-h-0' : ''">
        <slot />
      </div>

      <!-- Footer -->
      <div v-if="slots.footer" class="flex items-center justify-end gap-2 border-t border-border px-4 py-3 shrink-0">
        <slot name="footer" />
      </div>
    </div>
  </div>
</template>
