<script setup lang="ts">
// The session composer's context-window meter: tokens / limit, a bar, the
// percentage, /compact once past the warning level, and the claude.ai 5h window
// when reported. Settings come in as props (desktop: ContextMeter.vue reads them
// from the app settings), so the web client renders it too.
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { resolveContextLimit, formatTokensShort } from '@/lib/contextLimits'
import type { RateLimitWindows } from '@/stores/liveRuns'

const { t } = useI18n()

const props = defineProps<{
  /** Tokens currently occupying the context window (0 = nothing yet). */
  tokens: number
  /** Model id from system.init, used to resolve the context limit. */
  model: string | null
  /** Real claude.ai subscription rate-limit windows, if reported. */
  rateLimit?: RateLimitWindows | null
  /** Warn (and offer /compact) from this percentage on (the Settings string;
   * default 80). */
  warnPercent?: string | number | null
  /** Context limit set in Settings, overriding the model's own (the Settings
   * string; blank / absent = the model's). */
  limitOverride?: string | number | null
}>()

const emit = defineEmits<{ (e: 'compact'): void }>()

const warnAt = computed(() => {
  const v = Number(props.warnPercent)
  return Number.isFinite(v) && v > 0 ? v : 80
})

const limit = computed(() => {
  const override = Number(props.limitOverride)
  return resolveContextLimit(props.model, Number.isFinite(override) ? override : null)
})

const ratio = computed(() => (limit.value > 0 ? props.tokens / limit.value : 0))
const percent = computed(() => Math.min(100, Math.round(ratio.value * 100)))
const isWarn = computed(() => percent.value >= warnAt.value)
const isOver = computed(() => ratio.value >= 1)

const barClass = computed(() =>
  isOver.value ? 'bg-destructive' : isWarn.value ? 'bg-warning' : 'bg-primary/70',
)
const textClass = computed(() =>
  isOver.value ? 'text-destructive' : isWarn.value ? 'text-warning' : 'text-muted-foreground',
)

// Real claude.ai 5h window, shown as a secondary hint when available.
const fiveHour = computed(() => props.rateLimit?.fiveHour ?? null)
const fiveHourText = computed(() => {
  const w = fiveHour.value
  if (!w || w.utilization == null) return ''
  let s = `5h ${Math.round(w.utilization)}%`
  if (w.resetsAt) {
    const ms = new Date(w.resetsAt).getTime() - Date.now()
    if (ms > 0) {
      const h = ms / 3_600_000
      s += h >= 1 ? ` · resets ${Math.round(h)}h` : ` · resets ${Math.max(1, Math.round(ms / 60_000))}m`
    }
  }
  return s
})
</script>

<template>
  <!-- No padding of its own: it shares the composer's usage row with the account
       usage chips, and that row owns the spacing (see RunView). -->
  <div v-if="tokens > 0" class="flex shrink-0 items-center gap-2 text-2xs">
    <span class="font-mono shrink-0" :class="textClass">
      {{ formatTokensShort(tokens) }} / {{ formatTokensShort(limit) }}
    </span>
    <div class="relative h-1 flex-1 min-w-12 max-w-40 rounded-full bg-muted overflow-hidden">
      <div class="absolute inset-y-0 left-0 rounded-full transition-all" :class="barClass" :style="{ width: percent + '%' }" />
    </div>
    <span class="font-mono shrink-0 tabular-nums" :class="textClass">{{ percent }}%</span>
    <button
      v-if="isWarn"
      class="shrink-0 inline-flex items-center gap-1 rounded px-1.5 py-0.5 font-mono cursor-pointer transition-colors text-warning hover:bg-warning/10"
      :title="t('misc.context.compactTitle')"
      @click="emit('compact')"
    >
      /compact
    </button>
    <span
      v-if="fiveHourText"
      class="shrink-0 font-mono text-subtle-foreground"
      :title="t('misc.context.fiveHourTitle')"
    >· {{ fiveHourText }}</span>
  </div>
</template>
