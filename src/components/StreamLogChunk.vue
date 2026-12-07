<script setup lang="ts">
// One fixed-size slice of StreamLog's entries (see `@/lib/entryChunks`).
// Being a component of its own is the point: Vue skips a child whose props are
// unchanged, and the reactive reads of its entries (expanded cards, copy
// flashes…) are tracked by THIS chunk's render — so a streamed flush
// re-renders only the chunk that changed, not every entry of a long run.
//
// The per-entry `v-for` + `v-memo` lives here, not in StreamLog's slot: a
// v-for's memo cache belongs to the component whose template holds it, and in
// a slot every chunk would share StreamLog's single cache — a chunk would only
// hit it if it was the last one rendered. Here each chunk keeps its own. The
// entry's content comes from StreamLog's slot; its wrapper's memo deps and
// attributes from `memo` / `attrs`. Renders no element of its own: the
// entries stay direct children of the log.
import { toRaw, type Directive } from 'vue'
import { entryKey, type StreamEntry } from '@/lib/streamEvents'

const props = defineProps<{
  items: readonly StreamEntry[]
  /** Index of `items[0]` in the whole log. */
  start: number
  /** Day dividers of this chunk's entries (entry key → divider time). */
  dividers: ReadonlyMap<number, number>
  /** An entry's v-memo dependencies (`index`: its place in the whole log). */
  memo: (entry: StreamEntry, index: number, dividers: ReadonlyMap<number, number>) => unknown[]
  /** The entry wrapper's attributes. */
  attrs: (entry: StreamEntry, index: number) => Record<string, unknown>
  /** StreamLog's entry-size observer, applied to each wrapper. */
  entrySize: Directive<HTMLElement>
}>()

defineSlots<{
  default(props: { entry: StreamEntry; index: number; dividers: ReadonlyMap<number, number> }): unknown
}>()

// The id is written on first use, during render, and must not trigger.
const keyOf = (entry: StreamEntry): number => entryKey(toRaw(entry))
// Fixed for the chunk's life (StreamLog passes the same directive object).
const vEntrySize = props.entrySize
</script>

<template>
  <div
    v-for="(entry, j) in items"
    :key="keyOf(entry)"
    v-memo="memo(entry, start + j, dividers)"
    v-entry-size
    v-bind="attrs(entry, start + j)"
  >
    <slot :entry="entry" :index="start + j" :dividers="dividers" />
  </div>
</template>
