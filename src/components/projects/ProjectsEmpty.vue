<script setup lang="ts">
// The Projects page with no project yet (desktop and Remote Control web
// layout). `hint` says how to add one; the `action` slot is the desktop's Add
// button (the web adds projects on the desktop only).
import { FolderOpen } from 'lucide-vue-next'

defineProps<{
  title: string
  hint: string
}>()

defineSlots<{
  action?: () => unknown
}>()
</script>

<template>
  <div class="flex flex-col items-center justify-center h-full min-h-80 text-center">
    <div class="flex h-12 w-12 items-center justify-center rounded-xl bg-muted mb-4">
      <FolderOpen class="h-6 w-6 text-muted-foreground" :stroke-width="1.5" />
    </div>
    <p class="text-sm font-medium">{{ title }}</p>
    <p class="text-xs text-muted-foreground mt-1 max-w-50">{{ hint }}</p>
    <slot name="action" />
  </div>
</template>
