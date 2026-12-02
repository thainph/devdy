<script setup lang="ts">
/**
 * "Continue in Codex / Continue in Claude" button for the SessionComposer
 * run-settings popover. Disabled while the run is executing (matches desktop
 * rules) and hidden when the Host does not support FEATURE_HANDOFF.
 */
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { ArrowLeftRight } from 'lucide-vue-next'

const props = defineProps<{
  currentEngine: string
  running: boolean
}>()

const emit = defineEmits<{
  handoff: [targetEngine: string]
}>()

const { t } = useI18n()

const targetEngine = computed(() => (props.currentEngine === 'codex' ? 'claude' : 'codex'))
const label = computed(() =>
  props.currentEngine === 'codex'
    ? t('controller.handoff.continueInClaude')
    : t('controller.handoff.continueInCodex'),
)
</script>

<template>
  <div class="space-y-1.5">
    <p class="text-2xs font-medium uppercase tracking-wider text-muted-foreground">
      {{ t('controller.handoff.section') }}
    </p>
    <button
      type="button"
      class="flex w-full items-center gap-2 px-2.5 py-1.5 rounded-md text-sm font-medium border border-border bg-background hover:bg-accent transition-colors cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed"
      :disabled="running"
      :title="running ? t('controller.handoff.disabledRunning') : label"
      @click="emit('handoff', targetEngine)"
    >
      <ArrowLeftRight class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="2" />
      <span class="truncate">{{ label }}</span>
    </button>
  </div>
</template>
