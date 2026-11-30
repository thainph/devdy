<script setup lang="ts">
/**
 * The run view's right edge: a narrow strip of icon buttons, one per panel,
 * and a resizable slot left of it holding the ONE open panel. Clicking a button
 * opens its panel (closing any other); clicking it again, or the panel's own
 * close button, closes it. `floating` (narrow run body): the slot floats over
 * the chat instead of taking room, the strip stays put.
 *
 * The root is deliberately not `relative`, so the floating slot positions
 * against the run body (the same box the History overlay uses).
 */
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Button } from '@/components/ui'
import { useUILayoutStore } from '@/stores/uiLayout'
import type { SidePanelDef } from './types'

const props = defineProps<{
  panels: SidePanelDef[]
  openId: string | null
  floating?: boolean
}>()
const emit = defineEmits<{ 'update:openId': [id: string | null] }>()
const { t } = useI18n()
const layout = useUILayoutStore()
const root = ref<HTMLElement | null>(null)
const dragging = ref(false)
const bodyWidth = ref(0)
const requestedWidth = computed(() => layout.sidePanelWidths[shownId.value ?? ''] ?? (shownId.value === 'bash' ? 480 : 320))
const width = computed(() => {
  if (!bodyWidth.value) return requestedWidth.value
  const available = props.floating ? Math.max(0, bodyWidth.value - 36) : Math.max(280, bodyWidth.value - 36 - 280)
  return Math.min(requestedWidth.value, available)
})
let observer: ResizeObserver | null = null
onMounted(() => {
  const body = root.value?.parentElement
  if (!body) return
  observer = new ResizeObserver(() => { bodyWidth.value = body.clientWidth })
  observer.observe(body)
  bodyWidth.value = body.clientWidth
})
let cleanupDrag: (() => void) | null = null
function startResize(event: PointerEvent) {
  if (event.button !== 0 || !shownId.value) return
  event.preventDefault()
  const id = shownId.value
  const startX = event.clientX
  const startWidth = width.value
  const body = root.value?.parentElement
  dragging.value = true
  const move = (e: PointerEvent) => {
    const max = Math.max(280, (body?.clientWidth ?? 596) - 36 - 280)
    layout.setSidePanelWidth(id, Math.round(Math.max(280, Math.min(max, startWidth + startX - e.clientX))))
  }
  const end = () => { dragging.value = false; window.removeEventListener('pointermove', move); window.removeEventListener('pointerup', end); window.removeEventListener('pointercancel', end); cleanupDrag = null }
  cleanupDrag = end
  window.addEventListener('pointermove', move)
  window.addEventListener('pointerup', end)
  window.addEventListener('pointercancel', end)
}

// What the slot holds: kept for the length of the close slide, so the panel
// shrinks away instead of vanishing first.
const shownId = ref<string | null>(props.openId)
let clearTimer: ReturnType<typeof setTimeout> | null = null
watch(
  () => props.openId,
  (id) => {
    if (clearTimer) clearTimeout(clearTimer)
    clearTimer = null
    if (id) shownId.value = id
    else
      clearTimer = setTimeout(() => {
        clearTimer = null
        if (!props.openId) shownId.value = null
      }, 240)
  },
)
onBeforeUnmount(() => {
  if (clearTimer) clearTimeout(clearTimer)
  cleanupDrag?.()
  observer?.disconnect()
})
const shown = computed(() => props.panels.find((p) => p.id === shownId.value) ?? null)
const isOpen = computed(() => !!props.openId && props.panels.some((p) => p.id === props.openId))

function toggle(id: string) {
  emit('update:openId', props.openId === id ? null : id)
}
function buttonLabel(p: SidePanelDef): string {
  const name = t(p.labelKey)
  return p.id === props.openId ? t('sidePanels.close', { name }) : t('sidePanels.open', { name })
}
function countText(n: number): string {
  return n > 99 ? '99+' : String(n)
}
</script>

<template>
  <div ref="root" class="side-panels flex shrink-0 min-h-0">
    <!-- `run-side-slot` / `run-side-strip` (+ `is-open`, `is-floating`) are
         skin hooks (themes/tahoe.css). -->
    <div
      class="run-side-slot flex min-h-0 overflow-hidden transition-[width] duration-200 ease-out motion-reduce:transition-none"
      :class="[
        { 'is-open': isOpen, 'is-floating': floating, '!transition-none': dragging },
        floating ? 'absolute inset-y-0 right-9 z-30 bg-card' : 'bg-card/20',
        isOpen
          ? ['border-l border-border/60', floating && 'max-w-[calc(100%-36px)] shadow-2xl shadow-black/20']
          : '',
      ]"
      :style="{ width: isOpen ? `${width}px` : '0px' }"
    >
      <section
        v-if="shown"
        :key="shown.id"
        class="side-pane relative flex w-full min-w-0 flex-col min-h-0"
        role="region"
        :aria-label="t(shown.labelKey)"
      >
        <div v-if="isOpen" role="separator" aria-orientation="vertical" :aria-label="t('sidePanels.resize')" :title="t('sidePanels.resize')" class="absolute inset-y-0 left-0 z-10 w-1.5 cursor-col-resize hover:bg-primary/30" :class="dragging && 'bg-primary/30'" @pointerdown="startResize" />
        <component
          :is="shown.component"
          v-bind="shown.props ?? {}"
          v-on="shown.on ?? {}"
          @close="emit('update:openId', null)"
        />
      </section>
    </div>
    <nav
      class="run-side-strip flex w-9 shrink-0 flex-col items-center gap-2.5 border-l border-border/60 bg-sidebar py-2"
      :aria-label="t('sidePanels.strip')"
    >
      <Button
        v-for="p in panels"
        :key="p.id"
        variant="ghost"
        size="icon-sm"
        class="relative shrink-0"
        :class="p.id === openId && 'bg-primary/15 text-primary hover:bg-primary/20 hover:text-primary'"
        :title="buttonLabel(p)"
        :aria-label="buttonLabel(p)"
        :aria-expanded="p.id === openId"
        @click="toggle(p.id)"
      >
        <component :is="p.icon" class="h-3.5 w-3.5" :stroke-width="1.75" />
        <span
          v-if="p.count != null"
          class="absolute -bottom-0.5 -right-[3px] grid h-[13px] min-w-3.5 place-items-center rounded-full px-[3px] font-mono text-[10px] leading-none tabular-nums"
          :class="p.id === openId ? 'bg-primary text-primary-foreground' : 'bg-muted text-muted-foreground'"
          aria-hidden="true"
        >{{ countText(p.count) }}</span>
        <span
          v-if="p.alert"
          class="absolute right-px top-px h-1.5 w-1.5 rounded-full bg-destructive"
          aria-hidden="true"
        />
      </Button>
    </nav>
  </div>
</template>

<style scoped>
.side-pane {
  animation: side-pane-in 0.24s ease;
}
@keyframes side-pane-in {
  from {
    transform: translateX(28px);
    opacity: 0;
  }
}
@media (prefers-reduced-motion: reduce) {
  .side-pane {
    animation: none;
  }
}
</style>
