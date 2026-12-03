<script setup lang="ts">
/**
 * Small centered confirm dialog for the phone Controller (the shared `Modal`
 * reads `common.*` strings the Controller bundle does not load). Tapping the
 * dimmed backdrop, Escape and the phone's Back cancel it: while open it
 * registers with App's history like a bottom sheet ({@link SHEET_NAV_KEY}).
 */
import { inject, onBeforeUnmount, watch } from 'vue'
import { Button } from '@/components/ui'
import { SHEET_NAV_KEY } from '../sheetNav'

const props = defineProps<{
  open: boolean
  title: string
  message: string
  confirmLabel: string
  cancelLabel: string
  destructive?: boolean
}>()
const emit = defineEmits<{ confirm: []; cancel: [] }>()

const sheetNav = inject(SHEET_NAV_KEY, null)
let navHandle: number | null = null

function onKey(e: KeyboardEvent): void {
  if (e.key === 'Escape') emit('cancel')
}

function release(): void {
  window.removeEventListener('keydown', onKey)
  if (navHandle !== null) sheetNav?.closed(navHandle)
  navHandle = null
}

watch(
  () => props.open,
  (open) => {
    if (open && navHandle === null) {
      window.addEventListener('keydown', onKey)
      navHandle = sheetNav?.opened(() => emit('cancel')) ?? -1
    } else if (!open) {
      release()
    }
  },
  { immediate: true },
)
onBeforeUnmount(release)
</script>

<template>
  <div v-if="open" class="fixed inset-0 z-50 flex items-center justify-center p-4">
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
