<script setup lang="ts">
/**
 * P2: the session's status line, two groups of chips on one row:
 *  - left: the conductor workers chip (`#workers` slot, it opens the workers
 *    sheet) — or, in a session without workers, the context chip — plus a
 *    warning chip when a notice / prompt elsewhere / undecodable frame needs
 *    a look (it expands the details below);
 *  - right: the context chip (with workers) and the quota strip (`#quota`
 *    slot, one item per account, it opens the quota sheet). The strip gives
 *    way first: it scrolls sideways rather than overflow the line.
 * The context chip (12px ring + %, amber from 80 %) and the quota strip both
 * open the quota sheet, which shows this session's context on top. Every
 * chip follows {@link STATUS_CHIP}. Connection loss is not shown here: the
 * app-wide reconnect bar covers it.
 */
import { computed, inject, onBeforeUnmount, ref, watchEffect } from 'vue'
import { useI18n } from 'vue-i18n'
import { AlertTriangle, X } from 'lucide-vue-next'
import { resolveContextLimit, formatTokensShort } from '@/lib/contextLimits'
import { contextPercent, contextTone, ringDash } from '@/lib/controllerSessionStatus'
import { STATUS_CHIP, STATUS_CHIP_NEUTRAL } from './statusChip'
import { QUOTA_KEY } from '../quotaContext'

const { t } = useI18n()

const props = defineProps<{
  notice: string | null
  pendingElsewhere: string[]
  /** Context-window occupancy (tokens, 0 = none yet). */
  contextTokens: number
  contextModel: string | null
  /** Frames that could not be decrypted / parsed this session. */
  decodeErrors?: number
  /** The `#workers` slot has a chip to show. */
  showWorkers?: boolean
  /** The `#quota` slot has a strip to show. */
  showQuota?: boolean
}>()

const emit = defineEmits<{
  clearNotice: []
  openInbox: []
}>()

const expanded = ref(false)

const hasWarning = computed(() => !!props.notice || props.pendingElsewhere.length > 0 || !!props.decodeErrors)

// ── context chip (mirrors the desktop ContextMeter) ─────────────────────────
const RING_R = 6
const contextLimit = computed(() => resolveContextLimit(props.contextModel, null))
const contextPct = computed(() => contextPercent(props.contextTokens, contextLimit.value))
const tone = computed(() => contextTone(contextPct.value))
const ringStroke = computed(() =>
  tone.value === 'over' ? 'stroke-destructive' : tone.value === 'warn' ? 'stroke-warning' : 'stroke-success',
)
const contextText = computed(() =>
  tone.value === 'over' ? 'text-destructive' : tone.value === 'warn' ? 'text-warning' : 'text-foreground',
)
const contextTitle = computed(() =>
  t('controllerSession.strip.context', {
    used: formatTokensShort(props.contextTokens),
    limit: formatTokensShort(contextLimit.value),
    pct: contextPct.value,
  }),
)

// The quota sheet shows this session's context on top while the strip is up.
const quota = inject(QUOTA_KEY, null)
watchEffect(() => {
  if (!quota) return
  quota.sessionContext.value = props.contextTokens > 0
    ? {
        used: formatTokensShort(props.contextTokens),
        limit: formatTokensShort(contextLimit.value),
        pct: contextPct.value,
        tone: tone.value,
      }
    : null
})
onBeforeUnmount(() => {
  if (quota) quota.sessionContext.value = null
})
function openDetails(): void {
  if (quota) quota.sheetOpen.value = true
}

const show = computed(() => !!props.showWorkers || !!props.showQuota || hasWarning.value || props.contextTokens > 0)
</script>

<template>
  <div v-if="show" class="shrink-0 border-b border-border/60">
    <!-- One row: the left group (workers or context, then a warning), the
         right group pushed to the end (context with workers, then quota). -->
    <div class="flex items-center gap-1.5 bg-muted/20 px-2 py-1.5">
      <span v-if="showWorkers" class="order-1 flex shrink-0">
        <slot name="workers" />
      </span>
      <button
        v-if="contextTokens > 0"
        type="button"
        :class="[STATUS_CHIP, STATUS_CHIP_NEUTRAL, quota ? 'cursor-pointer' : 'cursor-default', showWorkers ? 'order-3 ml-auto' : 'order-1']"
        :title="contextTitle"
        :aria-label="contextTitle"
        :disabled="!quota"
        aria-haspopup="dialog"
        @click="openDetails"
      >
        <svg width="12" height="12" viewBox="0 0 16 16" class="shrink-0 -rotate-90" aria-hidden="true">
          <circle cx="8" cy="8" :r="RING_R" fill="none" class="stroke-foreground/15" stroke-width="2.5" />
          <circle
            cx="8" cy="8" :r="RING_R" fill="none" :class="ringStroke" stroke-width="2.5" stroke-linecap="round"
            :stroke-dasharray="ringDash(contextPct, RING_R)"
          />
        </svg>
        <b class="font-semibold tabular-nums" :class="contextText">{{ contextPct }}%</b>
      </button>
      <button
        v-if="hasWarning"
        type="button"
        :class="[STATUS_CHIP, 'order-2 border-warning/40 bg-warning/10 text-warning hover:bg-warning/20']"
        :aria-label="t('controller.strip.toggleDetails')"
        :aria-expanded="expanded"
        @click="expanded = !expanded"
      >
        <AlertTriangle class="h-3 w-3 shrink-0" :stroke-width="2" />
        <span v-if="pendingElsewhere.length">{{ t('controller.browser.pendingElsewhere', pendingElsewhere.length) }}</span>
        <span v-else-if="decodeErrors" class="tabular-nums">{{ decodeErrors }}</span>
        <span v-else class="max-w-28 truncate">{{ notice }}</span>
      </button>
      <!-- Quota strip (P2) plugs in here; it gives way first. -->
      <span class="order-4 flex min-w-0 justify-end" :class="!(showWorkers && contextTokens > 0) && 'ml-auto'">
        <slot name="quota" />
      </span>
    </div>

    <!-- Details of the warning chip -->
    <div v-if="expanded && hasWarning" class="border-t border-border/40 bg-muted/10">
      <button
        v-if="pendingElsewhere.length"
        class="w-full px-3 py-2 text-xs flex items-center justify-center gap-2 bg-warning/15 text-warning hover:bg-warning/25 transition-colors cursor-pointer"
        @click="emit('openInbox')"
      >
        <AlertTriangle class="h-3.5 w-3.5" :stroke-width="2" />
        {{ t('controller.browser.pendingElsewhere', pendingElsewhere.length) }}
      </button>

      <div v-if="decodeErrors" class="px-3 py-1.5 text-xs text-center bg-warning/15 text-warning">
        {{ t('controller.strip.decodeErrors', { count: decodeErrors }) }}
      </div>

      <div
        v-if="notice"
        class="px-3 py-1.5 text-xs text-center bg-muted/60 text-foreground/70 flex items-center justify-center gap-2"
      >
        {{ notice }}
        <button
          type="button"
          class="relative text-subtle-foreground hover:text-foreground cursor-pointer before:absolute before:-inset-4"
          :aria-label="t('controllerSession.strip.dismissNotice')"
          @click.stop="emit('clearNotice')"
        >
          <X class="h-3 w-3" :stroke-width="2" />
        </button>
      </div>
    </div>
  </div>
</template>
