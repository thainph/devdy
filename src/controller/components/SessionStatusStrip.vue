<script setup lang="ts">
/**
 * P2: the session's status line, two balanced groups of chips on one row:
 *  - left, about this run: the conductor workers chip (`#workers` slot) and
 *    the context chip (12px ring + %, amber from 80 %), plus a warning chip
 *    when a notice / prompt elsewhere / undecodable frame needs a look;
 *  - right, about the account: the quota mini pill (`#quota` slot, plugged in
 *    by the quota feature) and a 24px chevron that expands the details
 *    (context numbers, plan usage, notices).
 * Every chip follows {@link STATUS_CHIP}. Connection loss is not shown here:
 * the app-wide reconnect bar covers it.
 */
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { AlertTriangle, ChevronDown, X } from 'lucide-vue-next'
import { resolveContextLimit, formatTokensShort } from '@/lib/contextLimits'
import { contextPercent, contextTone, ringDash } from '@/lib/controllerSessionStatus'
import SessionPlanUsageBar from './SessionPlanUsageBar.vue'
import { STATUS_CHIP, STATUS_CHIP_NEUTRAL } from './statusChip'
import type { ClaudeAccountUsage, PlanBudget } from '../protocol'

const { t } = useI18n()

const props = defineProps<{
  notice: string | null
  pendingElsewhere: string[]
  /** Context-window occupancy (tokens, 0 = none yet). */
  contextTokens: number
  contextModel: string | null
  claude: PlanBudget | null
  codex: PlanBudget | null
  claudeAccount?: string | null
  claudeAccounts?: ClaudeAccountUsage[]
  /** Frames that could not be decrypted / parsed this session. */
  decodeErrors?: number
  /** The `#workers` slot has a chip to show. */
  showWorkers?: boolean
  /** The `#quota` slot has a pill to show. */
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

const show = computed(
  () =>
    !!props.showWorkers ||
    !!props.showQuota ||
    hasWarning.value ||
    props.contextTokens > 0 ||
    !!(props.claude ?? props.codex),
)
</script>

<template>
  <div v-if="show" class="shrink-0 border-b border-border/60">
    <div class="flex items-center justify-between gap-1.5 bg-muted/20 px-2 py-1.5">
      <div class="flex min-w-0 items-center gap-1.5 overflow-x-auto [scrollbar-width:none]">
        <slot name="workers" />
        <button
          v-if="contextTokens > 0"
          type="button"
          :class="[STATUS_CHIP, STATUS_CHIP_NEUTRAL]"
          :title="contextTitle"
          :aria-label="contextTitle"
          :aria-expanded="expanded"
          @click="expanded = !expanded"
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
          :class="[STATUS_CHIP, 'border-warning/40 bg-warning/10 text-warning hover:bg-warning/20']"
          :aria-label="t('controller.strip.toggleDetails')"
          :aria-expanded="expanded"
          @click="expanded = !expanded"
        >
          <AlertTriangle class="h-3 w-3 shrink-0" :stroke-width="2" />
          <span v-if="pendingElsewhere.length">{{ t('controller.browser.pendingElsewhere', pendingElsewhere.length) }}</span>
          <span v-else-if="decodeErrors" class="tabular-nums">{{ decodeErrors }}</span>
          <span v-else class="max-w-28 truncate">{{ notice }}</span>
        </button>
      </div>
      <div class="flex shrink-0 items-center gap-1.5">
        <!-- Quota mini pill (P17a) plugs in here. -->
        <slot name="quota" />
        <button
          type="button"
          class="relative grid h-6 w-6 shrink-0 place-items-center rounded-full text-muted-foreground hover:bg-accent hover:text-foreground cursor-pointer before:absolute before:-inset-2.5"
          :aria-label="t('controller.strip.toggleDetails')"
          :aria-expanded="expanded"
          @click="expanded = !expanded"
        >
          <ChevronDown class="h-4 w-4 transition-transform duration-200" :class="{ 'rotate-180': expanded }" :stroke-width="2" />
        </button>
      </div>
    </div>

    <!-- Expanded detail panel -->
    <div v-if="expanded" class="border-t border-border/40 bg-muted/10">
      <div v-if="contextTokens > 0" class="flex items-center gap-2 px-3 py-1.5 text-xs text-muted-foreground">
        <span class="flex-1">{{ t('controllerSession.strip.contextLabel') }}</span>
        <span class="font-mono tabular-nums" :class="contextText">
          {{ formatTokensShort(contextTokens) }} / {{ formatTokensShort(contextLimit) }} · {{ contextPct }}%
        </span>
      </div>

      <SessionPlanUsageBar
        :claude="claude"
        :codex="codex"
        :claude-account="claudeAccount"
        :claude-accounts="claudeAccounts"
      />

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
