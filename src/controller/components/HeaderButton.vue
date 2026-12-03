<script setup lang="ts">
/**
 * A square icon button for {@link ControllerHeader} (Back, Refresh, Disconnect…)
 * and other bare icon actions in the Controller (composer toolbar). A 44px tap
 * target (Apple HIG minimum); the icon inside keeps its own size.
 */
defineProps<{
  /** Tooltip + accessible name. */
  label: string
  /** Highlight (e.g. notifications on). */
  active?: boolean
  disabled?: boolean
}>()

defineEmits<{ click: [] }>()
</script>

<template>
  <button
    type="button"
    class="ui-btn ui-btn-ghost inline-flex h-11 w-11 shrink-0 items-center justify-center rounded-full transition-colors cursor-pointer hover:bg-accent disabled:opacity-50 disabled:cursor-not-allowed"
    :class="active ? 'text-success' : 'text-subtle-foreground hover:text-foreground'"
    :title="label"
    :aria-label="label"
    :disabled="disabled"
    @click="$emit('click')"
  >
    <slot />
  </button>
</template>
