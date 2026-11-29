<script setup lang="ts">
/**
 * The run view's right edge: a narrow strip of icon buttons, one per panel,
 * and a 320px slot left of it holding the ONE open panel. Clicking a button
 * opens its panel (closing any other); clicking it again, or the panel's own
 * close button, closes it. `floating` (narrow run body): the slot floats over
 * the chat instead of taking room, the strip stays put.
 *
 * The root is deliberately not `relative`, so the floating slot positions
 * against the run body (the same box the History overlay uses).
 */
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Button } from '@/components/ui'
import type { SidePanelDef } from './types'

const props = defineProps<{
  panels: SidePanelDef[]
  openId: string | null
  floating?: boolean
}>()
const emit = defineEmits<{ 'update:openId': [id: string | null] }>()
const { t } = useI18n()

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
  <div class="side-panels flex shrink-0 min-h-0">
    <!-- `run-side-slot` / `run-side-strip` (+ `is-open`, `is-floating`) are
         skin hooks (themes/tahoe.css). -->
    <div
      class="run-side-slot flex min-h-0 overflow-hidden transition-[width] duration-200 ease-out motion-reduce:transition-none"
      :class="[
        { 'is-open': isOpen, 'is-floating': floating },
        floating ? 'absolute inset-y-0 right-9 z-30 bg-card' : 'bg-card/20',
        isOpen
          ? ['w-80 border-l border-border/60', floating && 'max-w-[85%] shadow-2xl shadow-black/20']
          : 'w-0',
      ]"
    >
      <section
        v-if="shown"
        :key="shown.id"
        class="side-pane flex w-80 max-w-full shrink-0 flex-col min-h-0"
        role="region"
        :aria-label="t(shown.labelKey)"
      >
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
          class="absolute -bottom-0.5 -right-[3px] grid h-[13px] min-w-3.5 place-items-center rounded-full px-[3px] font-mono text-[9px] leading-none tabular-nums"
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
