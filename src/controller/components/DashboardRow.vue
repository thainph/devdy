<script setup lang="ts">
/**
 * One row of a Work Dashboard card: a toned glyph, a title and a muted
 * subtitle; the whole row is the tap target, with an optional action button
 * (`action` slot) on the right.
 */
import type { Component } from 'vue'
import type { DashboardTone } from './DashboardCard.vue'

defineProps<{
  icon: Component
  tone: DashboardTone
  title: string
  sub?: string
  /** Spin the glyph (a running session). */
  spin?: boolean
}>()

const emit = defineEmits<{
  open: []
}>()

defineSlots<{
  action?: () => unknown
}>()

const TONES: Record<DashboardTone, string> = {
  destructive: 'text-destructive',
  warning: 'text-warning',
  success: 'text-success',
  info: 'text-info',
  muted: 'text-muted-foreground',
}
</script>

<template>
  <div
    class="flex min-h-12 items-center gap-2.5 px-3 py-2 hover:bg-accent/50 active:bg-accent transition-colors cursor-pointer"
    role="button"
    tabindex="0"
    @click="emit('open')"
    @keydown.enter.prevent="emit('open')"
    @keydown.space.prevent="emit('open')"
  >
    <component :is="icon" class="h-4 w-4 shrink-0" :class="[TONES[tone], spin && 'animate-spin']" :stroke-width="2" />
    <span class="min-w-0 flex-1">
      <span class="block truncate text-sm">{{ title }}</span>
      <span v-if="sub" class="block truncate text-xs text-muted-foreground">{{ sub }}</span>
    </span>
    <span v-if="$slots.action" class="shrink-0" @click.stop @keydown.stop>
      <slot name="action" />
    </span>
  </div>
</template>
