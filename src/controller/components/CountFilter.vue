<script setup lang="ts" generic="T extends string">
/**
 * The list filter under a tab header (Mention, PR, Todo — mockups P19–P21): a
 * pill track of a few segments, each with its count. A segment whose count
 * needs the user (`tone: 'warning'`) shows it in amber while not zero.
 * Segments are 40px tall, padded to a 44px touch target.
 */
export interface CountFilterOption<V> {
  value: V
  label: string
  /** null = not known yet (no badge). */
  count: number | null
  tone?: 'warning'
  /** Marks the segment with a dot; the text says what it means. */
  dot?: string
}

defineProps<{
  options: CountFilterOption<T>[]
  /** What the filter picks from, for screen readers. */
  label: string
}>()

const model = defineModel<T>({ required: true })
</script>

<template>
  <div class="shrink-0 px-3 pt-2">
    <div
      class="ui-segmented grid gap-0.5 rounded-full bg-foreground/[0.07] p-[3px]"
      :style="{ gridTemplateColumns: `repeat(${options.length}, minmax(0, 1fr))` }"
      role="group"
      :aria-label="label"
    >
      <button
        v-for="o in options"
        :key="o.value"
        type="button"
        class="relative flex h-10 min-w-0 items-center justify-center gap-1 rounded-full px-1.5 text-[13px] font-medium transition-colors cursor-pointer before:absolute before:inset-x-0 before:-inset-y-0.5"
        :class="model === o.value ? 'is-active bg-card text-foreground shadow-sm' : 'text-muted-foreground hover:text-foreground'"
        :aria-pressed="model === o.value"
        @click="model = o.value"
      >
        <span class="truncate">{{ o.label }}</span>
        <span
          v-if="o.count !== null"
          class="h-[18px] min-w-[18px] shrink-0 rounded-full px-1.5 text-2xs leading-[18px] tabular-nums"
          :class="o.tone === 'warning' && o.count > 0 ? 'bg-warning text-warning-foreground' : 'bg-foreground/10'"
        >
          {{ o.count > 99 ? '99+' : o.count }}
        </span>
        <span v-if="o.dot" class="h-1.5 w-1.5 shrink-0 rounded-full bg-primary" role="img" :aria-label="o.dot" />
      </button>
    </div>
  </div>
</template>
