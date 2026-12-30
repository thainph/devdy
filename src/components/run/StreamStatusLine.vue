<script setup lang="ts">
// The live status line under a running turn (StreamLog with `motion`): what
// the agent is doing now (derived in `@/lib/streamStatus`), how long the turn
// has run, and the context size when known. Its label shimmers while the run
// is live and the window is active (chat-motion.css). The seconds tick only
// while the window is visible; this component exists only while a turn runs.
import { computed, onBeforeUnmount, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { compactTokens, elapsedSeconds, type StreamStatusKind } from '@/lib/streamStatus'
import { visibleInterval } from '@/lib/visibleInterval'

const props = defineProps<{
  kind: StreamStatusKind
  target?: string
  /** When the turn started (epoch ms). */
  since: number
  /** Context tokens, when known (0 / undefined: not shown). */
  tokens?: number
}>()

const { t } = useI18n()

const now = ref(Date.now())
const stop = visibleInterval(() => { now.value = Date.now() }, 1000)
onBeforeUnmount(stop)

const waiting = computed(() => props.kind === 'permission' || props.kind === 'question')

const label = computed(() => {
  const k = props.kind
  if (props.target && (k === 'reading' || k === 'editing' || k === 'writing' || k === 'running'
    || k === 'searching' || k === 'fetching' || k === 'agent' || k === 'tool')) {
    return t(`streamLog.status.${k}`, { target: props.target })
  }
  if (k === 'agent') return t('streamLog.status.agentPlain')
  if (k === 'tool') return t('streamLog.status.thinking')
  return t(`streamLog.status.${k}`)
})

const meta = computed(() => {
  const parts = [t('streamLog.status.elapsed', { n: elapsedSeconds(props.since, now.value) })]
  if (props.tokens && props.tokens > 0) parts.push(t('streamLog.status.tokens', { n: compactTokens(props.tokens) }))
  return parts.join(' · ')
})
</script>

<template>
  <div class="thinking-indicator stream-status flex min-w-0 items-center gap-2 text-xs">
    <span
      class="h-[7px] w-[7px] shrink-0 rounded-full"
      :class="waiting ? 'bg-warning' : 'bg-primary'"
      aria-hidden="true"
    />
    <span class="stream-status-label min-w-0 truncate font-medium text-subtle-foreground">{{ label }}</span>
    <span class="shrink-0 text-meta tabular-nums text-subtle-foreground/80">· {{ meta }}</span>
  </div>
</template>
