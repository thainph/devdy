<script setup lang="ts">
import { useI18n } from 'vue-i18n'
import { Square } from 'lucide-vue-next'
import type { RunAttentionNotice } from '../protocol'

defineProps<{ notices: RunAttentionNotice[] }>()
const emit = defineEmits<{ stop: [] }>()
const { t } = useI18n()

function text(n: RunAttentionNotice): string {
  const mins = n.params.mins ?? 0
  if (n.kind === 'quiet') return t('controller.session.attentionQuiet', { mins })
  if (n.kind === 'long_tool') return t('controller.session.attentionLongTool', { tool: n.params.tool ?? '', mins })
  if (n.kind === 'unresponsive') return t('controller.session.attentionUnresponsive', { mins })
  if (n.kind === 'unmonitored') return t('controller.session.attentionUnmonitored', { mins })
  if (n.kind === 'input_stalled') return t('controller.session.attentionInputStalled')
  if (n.kind === 'not_started') return t('controller.session.attentionNotStarted', { secs: n.params.secs ?? 0 })
  if (n.kind === 'permission_waiting') return t('controller.session.attentionPermissionWaiting', { tool: n.params.tool ?? '', mins })
  return n.message
}
</script>

<template>
  <div
    v-if="notices.length"
    class="shrink-0 px-3 py-2 text-xs bg-warning/10 text-warning border-b border-warning/20"
  >
    <div class="space-y-0.5">
      <p v-for="n in notices" :key="n.key">{{ text(n) }}</p>
    </div>
    <button
      type="button"
      class="mt-1.5 inline-flex items-center gap-1 rounded px-2 py-0.5 font-medium text-warning hover:bg-warning/20 cursor-pointer"
      @click="emit('stop')"
    >
      <Square class="h-3 w-3" :stroke-width="2" fill="currentColor" />
      {{ t('controller.session.attentionStop') }}
    </button>
  </div>
</template>
