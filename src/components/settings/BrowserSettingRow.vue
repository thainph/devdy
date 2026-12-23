<script setup lang="ts">
// One row of Settings → Browser: title + hint on the left, a control (switch,
// field, button) on the right — the boxed row FocusSettingsCard uses.
defineProps<{
  title: string
  hint?: string
}>()

defineSlots<{
  default?: () => unknown
  /** Extra content under the hint (a warning, a list). */
  below?: () => unknown
}>()
</script>

<template>
  <div class="rounded-lg border border-border/60 bg-muted/20 px-3.5 py-3">
    <div class="flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
      <div class="min-w-0 flex-[1_1_14rem]">
        <p class="text-xs font-medium text-foreground">{{ title }}</p>
        <p v-if="hint" class="mt-0.5 text-meta text-muted-foreground">{{ hint }}</p>
      </div>
      <div class="flex shrink-0 items-center gap-1.5">
        <slot />
      </div>
    </div>
    <div v-if="$slots.below" class="mt-2">
      <slot name="below" />
    </div>
  </div>
</template>
