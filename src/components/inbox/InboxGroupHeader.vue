<script setup lang="ts">
// Collapsible group header of the inbox lists (PR Inbox, GitHub Mentions):
// chevron · icon · name · count pill · optional extras, then actions on the
// right. The name truncates first; counts stay. Sticky: it stays at the top
// of the scrolling list while its rows pass under it. No fill at rest (the
// screen behind is a gradient / glass, a solid band would show); only while
// stuck (`data-stuck`) does it take a near-opaque fill so rows don't read
// through. A fill, not a backdrop blur: a sticky blur re-renders on every
// scroll frame (jank). The Tahoe skin swaps the fill for its sheet material.
import { ChevronRight } from 'lucide-vue-next'
import { onBeforeUnmount, onMounted, ref } from 'vue'

withDefaults(defineProps<{
  label: string
  count: number
  collapsed: boolean
  /** Repo names read better in mono. */
  mono?: boolean
}>(), { mono: false })

const emit = defineEmits<{ toggle: [] }>()

const el = ref<HTMLElement | null>(null)
const stuck = ref(false)
let observer: IntersectionObserver | null = null

function scrollParent(node: HTMLElement): HTMLElement | null {
  for (let p = node.parentElement; p; p = p.parentElement) {
    if (/(auto|scroll|overlay)/.test(getComputedStyle(p).overflowY)) return p
  }
  return null
}

// Stuck = pinned at the scroller's top edge: the 1px negative top margin
// clips it there, so it's partly outside the root with its top at/above it.
onMounted(() => {
  if (!el.value) return
  observer = new IntersectionObserver(
    ([entry]) => {
      const top = entry.rootBounds?.top ?? 0
      stuck.value = entry.intersectionRatio < 1 && entry.boundingClientRect.top <= top
    },
    { root: scrollParent(el.value), rootMargin: '-1px 0px 0px 0px', threshold: [1] },
  )
  observer.observe(el.value)
})
onBeforeUnmount(() => observer?.disconnect())
</script>

<template>
  <div
    ref="el"
    class="group/header inbox-group-header sticky top-0 z-10 flex min-w-0 items-center gap-2 py-1.5 data-[stuck]:bg-background/95"
    :data-stuck="stuck || undefined"
  >
    <button
      type="button"
      class="flex min-w-0 flex-1 items-center gap-2 text-left cursor-pointer"
      :aria-expanded="!collapsed"
      @click="emit('toggle')"
    >
      <ChevronRight
        class="h-3.5 w-3.5 shrink-0 text-muted-foreground transition-transform"
        :class="{ 'rotate-90': !collapsed }"
        :stroke-width="2"
      />
      <slot name="icon" />
      <span
        class="min-w-0 truncate text-xs font-semibold transition-colors group-hover/header:text-primary"
        :class="{ 'font-mono': mono }"
      >
        {{ label }}
      </span>
      <span class="flex h-4 min-w-4 shrink-0 items-center justify-center rounded-full bg-muted px-1.5 text-2xs font-medium text-muted-foreground">
        {{ count }}
      </span>
      <slot name="extra" />
    </button>
    <div v-if="$slots.actions" class="flex shrink-0 items-center gap-1">
      <slot name="actions" />
    </div>
  </div>
</template>
