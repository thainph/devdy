<script setup lang="ts">
// "Latest": back to the bottom of the transcript after scrolling up away from it.
// Callers wrap it in <Transition name="motion-pop"> (fades + scales in and out,
// chat-motion.css); its colour change on hover stays a plain transition.
import { useI18n } from 'vue-i18n'
import { ChevronDown } from 'lucide-vue-next'

const emit = defineEmits<{ click: [] }>()
const { t } = useI18n()
</script>

<template>
  <button
    class="absolute bottom-4 right-4 z-10 flex items-center gap-1 rounded-full border border-border bg-card px-3 py-1.5 text-meta font-mono text-foreground/80 shadow-md transition-colors hover:bg-card hover:text-foreground cursor-pointer"
    :title="t('run.scrollToLatest')"
    @click="emit('click')"
  >
    <ChevronDown class="h-3.5 w-3.5" :stroke-width="2" />
    {{ t('run.latest') }}
  </button>
</template>
