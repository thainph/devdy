<script setup lang="ts">
/**
 * Focus mode (⌘.): the chrome is gone, so a faint pill at the top is the way
 * back (also ⌘. and Esc). Shared by the desktop app and the Remote Control
 * web client.
 */
import { useI18n } from 'vue-i18n'
import { Minimize2 } from 'lucide-vue-next'
import { Button } from '@/components/ui'

defineProps<{
  /** The shortcut shown on the button (⌘. / Ctrl+.). */
  shortcut: string
}>()
const emit = defineEmits<{ exit: [] }>()

const { t } = useI18n()
</script>

<template>
  <div
    class="focus-pill fixed left-1/2 top-2 z-40 flex -translate-x-1/2 items-center gap-2 rounded-full border border-border/70 bg-card py-1 pl-3 pr-1 text-meta text-muted-foreground shadow-lg"
  >
    <span>{{ t('listPane.focus') }}</span>
    <Button variant="outline" size="xs" @click="emit('exit')">
      <Minimize2 class="h-3 w-3" :stroke-width="2" />
      {{ t('listPane.exitFocus') }}
      <kbd class="ml-0.5 font-mono text-2xs opacity-70">{{ shortcut }}</kbd>
    </Button>
  </div>
</template>

<style scoped>
/* Faint until reached for, so it doesn't sit on the content. */
.focus-pill {
  opacity: 0.4;
  transition: opacity 150ms ease;
}
.focus-pill:hover,
.focus-pill:focus-within {
  opacity: 1;
}

@media (prefers-reduced-motion: reduce) {
  .focus-pill {
    transition: none;
  }
}
</style>
