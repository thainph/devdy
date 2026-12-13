<script setup lang="ts">
/**
 * The top bar every Controller tab and editor shares, so the screens read as
 * one app: an optional leading control (Back), the screen title, the actions
 * on the right and, in the top-right corner, an optional badge (connection
 * state). Under it, on every screen, the {@link ReconnectBar} while the Host
 * can't be reached.
 */
import ReconnectBar from './ReconnectBar.vue'

defineProps<{
  title: string
}>()
</script>

<template>
  <div class="shrink-0">
    <header class="app-titlebar flex h-12 items-center gap-1 pl-3 pr-1 border-b border-border">
      <slot name="leading" />
      <!-- #title replaces the plain title (e.g. the session's title + status). -->
      <slot name="title">
        <h1 class="min-w-0 shrink truncate text-base font-semibold">{{ title }}</h1>
      </slot>
      <div class="ml-auto flex min-w-0 shrink-0 items-center">
        <slot />
      </div>
      <slot name="badge" />
    </header>
    <ReconnectBar />
  </div>
</template>
