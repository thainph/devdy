<script setup lang="ts">
/** On a conductor worker's own session: one row leading back to its conductor. */
import { useI18n } from 'vue-i18n'
import { ChevronLeft } from 'lucide-vue-next'

defineProps<{ name: string }>()
const emit = defineEmits<{ open: [] }>()
const { t } = useI18n()
</script>

<template>
  <button
    type="button"
    class="mx-2.5 mt-1.5 shrink-0 flex min-h-9 items-center gap-1.5 rounded-xl ctl-glass-fill border border-border/60 bg-card/70 px-2.5 py-1.5 text-left text-xs text-muted-foreground hover:bg-accent transition-colors cursor-pointer"
    :title="t('controller.conductor.backToConductor')"
    @click="emit('open')"
  >
    <ChevronLeft class="h-3.5 w-3.5 shrink-0" :stroke-width="2" />
    <span class="min-w-0 flex-1 truncate">{{ t('controller.conductor.workerOf', { name }) }}</span>
  </button>
</template>
