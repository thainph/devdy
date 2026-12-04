<script setup lang="ts">
/**
 * The main area, whole or split (stores/workspaceTabs): the `left` slot (the
 * session while split) and the `right` slot (any other screen), a draggable
 * divider between them. A click in a half focuses it, so keyboard shortcuts act
 * there. Shared by the desktop app (src/App.vue) and the Remote Control web
 * client's desktop layout.
 *
 * The right half is always in the DOM (hidden when not split): the desktop
 * teleports the split tab's screen into it.
 *
 * Divider: drag, ←/→ (⇧ for big steps), Home / End, double-click or Enter =
 * 50/50. The ratio is the left pane's share; both panes keep a minimum width
 * (lib/workspaceState `SPLIT_MIN_*`).
 */
import { computed, ref } from 'vue'
import { clampRatio, DEFAULT_SPLIT_RATIO, SPLIT_MIN_LEFT, SPLIT_MIN_RIGHT, type PaneSide } from '@/lib/workspaceState'

const props = defineProps<{
  isSplit: boolean
  focused: PaneSide
  /** The left pane's share while split (persisted by the parent). */
  ratio: number
  /** The divider's accessible name / tooltip. */
  resizeLabel: string
}>()

const emit = defineEmits<{
  /** A pointer went down in a half. */
  focus: [pane: PaneSide]
  /** Keep the divider here (`total`: the area's width, px). */
  'set-ratio': [ratio: number, total: number]
}>()

const splitRef = ref<HTMLElement | null>(null)
const dragRatio = ref<number | null>(null)
const splitRatio = computed(() => dragRatio.value ?? props.ratio)

function splitWidth(): number {
  return splitRef.value?.getBoundingClientRect().width ?? 0
}

function startDividerDrag(e: PointerEvent) {
  if (e.button !== 0) return
  const el = e.currentTarget as HTMLElement
  const rect = splitRef.value?.getBoundingClientRect()
  if (!rect || rect.width <= 0) return
  e.preventDefault()
  el.setPointerCapture(e.pointerId)
  const move = (ev: PointerEvent) => {
    dragRatio.value = clampRatio((ev.clientX - rect.left) / rect.width, rect.width)
  }
  const up = () => {
    el.removeEventListener('pointermove', move)
    el.removeEventListener('pointerup', up)
    el.removeEventListener('pointercancel', up)
    if (dragRatio.value != null) emit('set-ratio', dragRatio.value, rect.width)
    dragRatio.value = null
  }
  el.addEventListener('pointermove', move)
  el.addEventListener('pointerup', up)
  el.addEventListener('pointercancel', up)
}

function onDividerKey(e: KeyboardEvent) {
  const total = splitWidth()
  const step = e.shiftKey ? 0.1 : 0.02
  let next: number | null = null
  if (e.key === 'ArrowLeft') next = splitRatio.value - step
  else if (e.key === 'ArrowRight') next = splitRatio.value + step
  else if (e.key === 'Home') next = 0
  else if (e.key === 'End') next = 1
  else if (e.key === 'Enter') next = DEFAULT_SPLIT_RATIO
  if (next == null) return
  e.preventDefault()
  emit('set-ratio', clampRatio(next, total), total)
}

function resetSplitRatio() {
  emit('set-ratio', DEFAULT_SPLIT_RATIO, splitWidth())
}
</script>

<template>
  <div ref="splitRef" class="split-host flex h-full min-h-0" :class="{ 'is-split': isSplit }">
    <div
      data-pane="left"
      class="h-full min-w-0 flex-1 overflow-auto"
      :class="isSplit && [
        'split-pane',
        focused === 'left' && 'is-focused shadow-[inset_0_2px_0_hsl(var(--primary))]',
      ]"
      :style="isSplit ? { flex: `${splitRatio} 1 0`, minWidth: `min(${SPLIT_MIN_LEFT}px, 50%)` } : undefined"
      @pointerdown.capture="emit('focus', 'left')"
    >
      <slot name="left" />
    </div>
    <div
      v-if="isSplit"
      class="split-divider"
      :class="{ 'is-dragging': dragRatio != null }"
      role="separator"
      aria-orientation="vertical"
      tabindex="0"
      :aria-valuenow="Math.round(splitRatio * 100)"
      aria-valuemin="0"
      aria-valuemax="100"
      :aria-label="resizeLabel"
      :title="resizeLabel"
      @pointerdown="startDividerDrag"
      @dblclick="resetSplitRatio"
      @keydown="onDividerKey"
    />
    <section
      v-show="isSplit"
      data-pane="right"
      class="flex h-full min-w-0 flex-1 flex-col"
      :class="isSplit && [
        'split-pane',
        focused === 'right' && 'is-focused shadow-[inset_0_2px_0_hsl(var(--primary))]',
      ]"
      :style="isSplit ? { flex: `${1 - splitRatio} 1 0`, minWidth: `min(${SPLIT_MIN_RIGHT}px, 50%)` } : undefined"
      @pointerdown.capture="emit('focus', 'right')"
    >
      <slot name="right" />
    </section>
  </div>
</template>

<style scoped>
/* A wide grab area around a 1px line, with a grip in the middle. */
.split-divider {
  position: relative;
  flex-shrink: 0;
  width: 7px;
  margin: 0 -3px;
  z-index: 5;
  cursor: col-resize;
  touch-action: none;
  outline: none;
}
.split-divider::before {
  content: '';
  position: absolute;
  inset: 0 3px;
  background: hsl(var(--border) / 0.6);
  transition: background-color 120ms ease;
}
.split-divider::after {
  content: '';
  position: absolute;
  top: 50%;
  left: 1px;
  width: 5px;
  height: 28px;
  margin-top: -14px;
  border-radius: 9999px;
  background: hsl(var(--muted-foreground) / 0.35);
  opacity: 0;
  transition: opacity 120ms ease;
}
.split-divider:hover::before,
.split-divider:focus-visible::before,
.split-divider.is-dragging::before {
  inset: 0 2px;
  background: hsl(var(--primary));
}
.split-divider:hover::after,
.split-divider:focus-visible::after,
.split-divider.is-dragging::after {
  opacity: 1;
}
</style>
