<script setup lang="ts">
// One fixed-size slice of StreamLog's entries (see `@/lib/entryChunks`). It
// only hands its props to StreamLog's slot, which renders the entries: being
// a component of its own is the point. Vue skips a child whose props are
// unchanged, and the slot's reactive reads (expanded cards, copy flashes…) are
// tracked by THIS chunk's render — so a streamed flush re-renders only the
// chunk that changed, not every entry of a long run. Renders no element of
// its own: the entries stay direct children of the log.
import type { StreamEntry } from '@/lib/streamEvents'

defineProps<{
  items: readonly StreamEntry[]
  /** Index of `items[0]` in the whole log. */
  start: number
  /** Day dividers of this chunk's entries (entry key → divider time). */
  dividers: ReadonlyMap<number, number>
}>()

defineSlots<{
  default(props: { items: readonly StreamEntry[]; start: number; dividers: ReadonlyMap<number, number> }): unknown
}>()
</script>

<template>
  <slot :items="items" :start="start" :dividers="dividers" />
</template>
