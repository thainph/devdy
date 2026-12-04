<script setup lang="ts">
/**
 * The app's title bar: brand + the tab strip (default slot) + global actions
 * (`actions` slot, right-aligned) on ONE 44px row spanning the whole window,
 * above both columns. Shared by the desktop app (src/App.vue) and the Remote
 * Control web client's desktop layout (C/desktop/DesktopShell.vue).
 *
 * This is the app's only chrome row. The sidebar has no brand header of its
 * own, so nothing competes with a view's header for the top line.
 */
defineProps<{
  /** The divider between the brand and the tabs (only while there are tabs). */
  divider?: boolean
}>()
</script>

<template>
  <header class="app-titlebar flex items-center gap-2 h-11 px-3 shrink-0 bg-sidebar border-b border-border/50">
    <img src="/logo.png" alt="Devdy" class="h-[18px] w-[18px] rounded shrink-0" />
    <p class="text-body font-semibold leading-none tracking-tight shrink-0">Devdy</p>
    <div v-if="divider" class="h-4 w-px bg-border shrink-0 mx-1" aria-hidden="true" />

    <slot />

    <div class="ml-auto flex shrink-0 items-center gap-2">
      <slot name="actions" />
    </div>
  </header>
</template>
