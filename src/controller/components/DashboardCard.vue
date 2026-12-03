<script setup lang="ts">
/**
 * One card of the phone's Work Dashboard (the first tab): a toned top edge,
 * icon + title + count, an optional freshness line, its own load states
 * (`ListState`) around at most three rows, and a "See all" footer that opens
 * the screen holding the whole list.
 */
import type { Component } from 'vue'
import { ChevronRight } from 'lucide-vue-next'
import ListState from './ListState.vue'

export type DashboardTone = 'destructive' | 'warning' | 'success' | 'info' | 'muted'

withDefaults(defineProps<{
  icon: Component
  tone: DashboardTone
  title: string
  /** The card's headline number; null hides it (not loaded yet). */
  count?: number | null
  /** "updated 3 min ago", or nothing when the data has no fetch time. */
  freshness?: string | null
  failed?: boolean
  loading?: boolean
  empty?: boolean
  emptyText?: string
  /** The footer link; omitted = no footer. */
  seeAll?: string | null
}>(), {
  count: null,
  freshness: null,
  failed: false,
  loading: false,
  empty: false,
  emptyText: '',
  seeAll: null,
})

const emit = defineEmits<{
  retry: []
  'see-all': []
}>()

defineSlots<{
  default?: () => unknown
}>()

// Static class names so Tailwind sees each of them.
const TONES: Record<DashboardTone, { edge: string; chip: string; text: string }> = {
  destructive: { edge: 'border-t-destructive', chip: 'bg-destructive/15 text-destructive', text: 'text-destructive' },
  warning: { edge: 'border-t-warning', chip: 'bg-warning/15 text-warning', text: 'text-warning' },
  success: { edge: 'border-t-success', chip: 'bg-success/15 text-success', text: 'text-success' },
  info: { edge: 'border-t-info', chip: 'bg-info/15 text-info', text: 'text-info' },
  muted: { edge: 'border-t-border', chip: 'bg-muted text-muted-foreground', text: 'text-muted-foreground' },
}
</script>

<template>
  <section
    class="ui-card scroll-mt-3 overflow-hidden rounded-xl border border-border border-t-[3px] bg-card"
    :class="TONES[tone].edge"
  >
    <header class="flex items-center gap-2 px-3 pt-2.5 pb-1.5">
      <span class="grid h-7 w-7 shrink-0 place-items-center rounded-lg" :class="TONES[tone].chip">
        <component :is="icon" class="h-4 w-4" :stroke-width="2" />
      </span>
      <span class="min-w-0 flex-1">
        <span class="block truncate text-sm font-semibold">{{ title }}</span>
        <span v-if="freshness" class="block truncate text-2xs text-subtle-foreground">{{ freshness }}</span>
      </span>
      <span
        v-if="count !== null"
        class="shrink-0 text-xl font-bold tabular-nums"
        :class="count > 0 ? TONES[tone].text : 'text-subtle-foreground'"
      >
        {{ count }}
      </span>
    </header>

    <ListState
      :failed="failed"
      :loading="loading"
      :empty="empty"
      @retry="emit('retry')"
    >
      <template #empty>
        <p class="border-t border-border/50 px-3 py-3 text-center text-xs text-subtle-foreground">{{ emptyText }}</p>
      </template>
      <div class="divide-y divide-border/50 border-t border-border/50">
        <slot />
      </div>
    </ListState>

    <button
      v-if="seeAll"
      type="button"
      class="flex min-h-11 w-full items-center justify-center gap-1 border-t border-border/50 text-xs font-medium text-primary hover:bg-accent/50 transition-colors cursor-pointer"
      @click="emit('see-all')"
    >
      {{ seeAll }}
      <ChevronRight class="h-3.5 w-3.5" :stroke-width="2" />
    </button>
  </section>
</template>
