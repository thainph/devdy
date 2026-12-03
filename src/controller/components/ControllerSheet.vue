<script setup lang="ts">
/**
 * The one bottom sheet of the Remote Control phone client (More, project
 * picker, run actions, changed files, confirmations): a floating glass panel
 * over a scrim, above the tab bar, with a grabber, an optional title and a
 * 44px close button. Dragging the grabber / header down closes it, as do a
 * scrim tap and Escape. The body scrolls inside the panel (never the page
 * behind it); `top` (a search field) stays pinned above it and `footer`
 * under it.
 *
 * Mount it with `v-if` and drop it on `close`. It is not teleported, so a
 * later full-screen overlay (the file viewer) still stacks above it. While
 * open it registers with App's history ({@link SHEET_NAV_KEY}) so the phone's
 * Back closes it first; `back: false` for a sheet App already layers itself.
 */
import { inject, onBeforeUnmount, onMounted, ref, useSlots } from 'vue'
import { useI18n } from 'vue-i18n'
import { X } from 'lucide-vue-next'
import { sheetDragOffset, shouldDismissSheet } from '@/lib/controllerSheetDrag'
import HeaderButton from './HeaderButton.vue'
import { SHEET_NAV_KEY } from '../sheetNav'

const props = withDefaults(
  defineProps<{
    /** Heading in the sheet's header; the `header` slot replaces it. */
    title?: string
    /** Accessible name when there is no visible title. */
    label?: string
    /** Show the 44px close button (default on). */
    closable?: boolean
    /** `alertdialog` for a confirmation. */
    role?: 'dialog' | 'alertdialog'
    /** Register with the phone's Back (default on). */
    back?: boolean
  }>(),
  { title: undefined, label: undefined, closable: true, role: 'dialog', back: true },
)

const emit = defineEmits<{ close: [] }>()
const slots = useSlots()
const { t } = useI18n()

const panel = ref<HTMLElement | null>(null)
const dragY = ref(0)
const dragging = ref(false)
let start: { y: number; t: number; id: number } | null = null

function onPointerDown(e: PointerEvent): void {
  if (e.pointerType === 'mouse' && e.button !== 0) return
  // Buttons in the header (close, back) keep their own tap.
  if ((e.target as Element | null)?.closest('button, a, input, textarea, select')) return
  start = { y: e.clientY, t: e.timeStamp, id: e.pointerId }
  dragging.value = true
  ;(e.currentTarget as Element).setPointerCapture?.(e.pointerId)
}

function onPointerMove(e: PointerEvent): void {
  if (!start || e.pointerId !== start.id) return
  dragY.value = sheetDragOffset(start.y, e.clientY)
}

function onPointerUp(e: PointerEvent): void {
  if (!start || e.pointerId !== start.id) return
  const close = shouldDismissSheet(dragY.value, e.timeStamp - start.t, panel.value?.offsetHeight ?? 0)
  start = null
  dragging.value = false
  if (close) emit('close')
  else dragY.value = 0
}

function onPointerCancel(): void {
  start = null
  dragging.value = false
  dragY.value = 0
}

function onKey(e: KeyboardEvent): void {
  if (e.key === 'Escape') emit('close')
}
const sheetNav = props.back ? inject(SHEET_NAV_KEY, null) : null
let navHandle: number | null = null
onMounted(() => {
  window.addEventListener('keydown', onKey)
  navHandle = sheetNav?.opened(() => emit('close')) ?? null
})
onBeforeUnmount(() => {
  window.removeEventListener('keydown', onKey)
  if (navHandle !== null) sheetNav?.closed(navHandle)
})

const hasHeader = () => !!(props.title || slots.header || props.closable)
</script>

<template>
  <div class="fixed inset-0 z-40 flex flex-col justify-end text-foreground">
    <Transition
      appear
      enter-active-class="transition-opacity duration-200"
      enter-from-class="opacity-0"
    >
      <div
        class="ui-backdrop absolute inset-0 touch-none overscroll-contain bg-black/40"
        aria-hidden="true"
        @click="emit('close')"
      />
    </Transition>
    <Transition
      appear
      enter-active-class="transition-transform duration-250 ease-out"
      enter-from-class="translate-y-full"
    >
      <div
        ref="panel"
        :role="role"
        aria-modal="true"
        :aria-label="title ?? label"
        class="ctl-sheet ctl-sheet-float relative flex flex-col rounded-t-2xl border-t border-border bg-card pb-[max(0.5rem,env(safe-area-inset-bottom))] shadow-2xl"
        :class="dragging ? '' : 'transition-transform duration-200 ease-out'"
        :style="{
          maxHeight: 'min(85dvh, calc(100dvh - env(safe-area-inset-top) - 1.5rem))',
          transform: dragY ? `translateY(${dragY}px)` : undefined,
        }"
      >
        <!-- Grabber + header: the drag handle. -->
        <div
          class="shrink-0 touch-none select-none"
          @pointerdown="onPointerDown"
          @pointermove="onPointerMove"
          @pointerup="onPointerUp"
          @pointercancel="onPointerCancel"
        >
          <div class="flex justify-center pt-2 pb-1">
            <div class="h-1.5 w-10 rounded-full bg-foreground/20" />
          </div>
          <div v-if="hasHeader()" class="flex min-h-11 items-center gap-1 pl-4 pr-1">
            <div class="flex min-w-0 flex-1 items-center gap-1">
              <slot name="header">
                <h2 v-if="title" class="min-w-0 truncate text-base font-semibold">{{ title }}</h2>
              </slot>
            </div>
            <HeaderButton v-if="closable" :label="t('controller.sheet.close')" @click="emit('close')">
              <X class="h-5 w-5" :stroke-width="2" />
            </HeaderButton>
          </div>
        </div>

        <div v-if="slots.top" class="shrink-0">
          <slot name="top" />
        </div>

        <div class="min-h-0 flex-1 overflow-y-auto overscroll-contain">
          <slot />
        </div>

        <div v-if="slots.footer" class="shrink-0">
          <slot name="footer" />
        </div>
      </div>
    </Transition>
  </div>
</template>
