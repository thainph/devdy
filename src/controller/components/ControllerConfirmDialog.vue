<script setup lang="ts">
/**
 * Small centered confirm dialog for the phone Controller (the shared `Modal`
 * reads `common.*` strings the Controller bundle does not load). Tapping the
 * dimmed backdrop cancels.
 */
import { Button } from '@/components/ui'

defineProps<{
  open: boolean
  title: string
  message: string
  confirmLabel: string
  cancelLabel: string
  destructive?: boolean
}>()
const emit = defineEmits<{ confirm: []; cancel: [] }>()
</script>

<template>
  <div v-if="open" class="fixed inset-0 z-50 flex items-center justify-center p-4" @keydown.esc="emit('cancel')">
    <button
      type="button"
      class="absolute inset-0 bg-black/60 cursor-default"
      tabindex="-1"
      :aria-label="cancelLabel"
      @click="emit('cancel')"
    />
    <div
      class="relative w-full max-w-sm rounded-xl border border-border bg-popover p-4 shadow-2xl shadow-black/30"
      role="alertdialog"
      aria-modal="true"
      :aria-label="title"
    >
      <h2 class="text-base font-semibold text-popover-foreground">{{ title }}</h2>
      <p class="mt-1.5 text-sm text-muted-foreground">{{ message }}</p>
      <div class="mt-4 grid grid-cols-2 gap-2">
        <Button variant="outline" class="h-11 w-full text-sm" @click="emit('cancel')">{{ cancelLabel }}</Button>
        <Button
          :variant="destructive ? 'destructive' : 'primary'"
          class="h-11 w-full text-sm"
          @click="emit('confirm')"
        >
          {{ confirmLabel }}
        </Button>
      </div>
    </div>
  </div>
</template>
