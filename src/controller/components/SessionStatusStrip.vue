<script setup lang="ts">
/**
 * A8: Compact status strip that merges the plan-usage bar, pending-elsewhere
 * banner, reconnect/error banner, host notice, and context-usage bar into ONE
 * thin row under the session header.
 *
 * Collapsed: a single line showing the context % meter, plan 5-hour %, and a
 * warning icon for any alert state. Tapping the strip or its chevron expands a
 * detail panel that renders the full sub-components.
 *
 * The strip's background changes with connection state so a reconnect or error
 * is always visible even without expanding.
 */
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { AlertTriangle, ChevronDown, Loader, WifiOff, X } from 'lucide-vue-next'
import { resolveContextLimit, formatTokensShort } from '@/lib/contextLimits'
import SessionPlanUsageBar from './SessionPlanUsageBar.vue'
import type { ConnStatus } from '../connection'
import type { ClaudeAccountUsage, PlanBudget } from '../protocol'
import type { RateLimitWindows } from '@/stores/liveRuns'
import type { UsageInfo } from '../runStore'

const { t } = useI18n()

const props = defineProps<{
  status: ConnStatus
  lastError: string | null
  notice: string | null
  pendingElsewhere: string[]
  /** Context-window occupancy (tokens, 0 = none yet). */
  contextTokens: number
  contextModel: string | null
  engine: string
  rateLimit?: RateLimitWindows | null
  usage?: UsageInfo | null
  claude: PlanBudget | null
  codex: PlanBudget | null
  claudeAccount?: string | null
  claudeAccounts?: ClaudeAccountUsage[]
  /** Frames that could not be decrypted / parsed this session. */
  decodeErrors?: number
}>()

const emit = defineEmits<{
  clearNotice: []
  openInbox: []
}>()

const expanded = ref(false)

const isConnected = computed(() => props.status === 'connected')
const isReconnecting = computed(() => props.status === 'reconnecting')
const isError = computed(() => props.status === 'error')

const hasWarning = computed(
  () => isReconnecting.value || isError.value || !!props.notice || props.pendingElsewhere.length > 0,
)

const stripBg = computed(() => {
  if (isError.value) return 'bg-destructive/15'
  if (isReconnecting.value) return 'bg-warning/15'
  if (hasWarning.value) return 'bg-muted/30'
  return 'bg-muted/20'
})

const stripTextClass = computed(() => {
  if (isError.value) return 'text-destructive'
  if (isReconnecting.value) return 'text-warning'
  return 'text-muted-foreground'
})

// ── context-window summary (mirrors the desktop ContextMeter) ────────────────
const WARN_PERCENT = 80
const contextLimit = computed(() => resolveContextLimit(props.contextModel, null))
const contextRatio = computed(() => (contextLimit.value > 0 ? props.contextTokens / contextLimit.value : 0))
const contextPct = computed(() => Math.min(100, Math.round(contextRatio.value * 100)))
const isContextWarn = computed(() => contextPct.value >= WARN_PERCENT)
const isContextOver = computed(() => contextRatio.value >= 1)
const contextBarClass = computed(() =>
  isContextOver.value ? 'bg-destructive' : isContextWarn.value ? 'bg-warning' : 'bg-info/70',
)
const contextTextClass = computed(() => {
  if (!isConnected.value) return stripTextClass.value
  return isContextOver.value ? 'text-destructive' : isContextWarn.value ? 'text-warning' : 'text-muted-foreground'
})

// ── plan 5-hour usage hint ───────────────────────────────────────────────────
const fiveHourText = computed(() => {
  const w = props.rateLimit?.fiveHour
  if (!w || w.utilization == null) return ''
  return `5h ${Math.round(w.utilization)}%`
})

// Show the strip when there's something meaningful to display.
const show = computed(
  () =>
    hasWarning.value ||
    !!props.decodeErrors ||
    props.contextTokens > 0 ||
    !!fiveHourText.value ||
    !!(props.claude ?? props.codex),
)

// Collapse on notice-dismiss so the panel doesn't stay open empty.
function dismissNotice(): void {
  emit('clearNotice')
}
</script>

<template>
  <div v-if="show" class="shrink-0 border-b border-border/60">
    <!-- One-line strip (always visible) -->
    <button
      type="button"
      class="w-full flex items-center gap-2 px-3 py-1 text-2xs cursor-pointer transition-colors"
      :class="[stripBg, expanded ? 'border-b border-border/40' : '']"
      :aria-label="t('controller.strip.toggleDetails')"
      :aria-expanded="expanded"
      @click="expanded = !expanded"
    >
      <!-- Connection / warning indicator -->
      <Loader
        v-if="isReconnecting"
        class="h-3 w-3 shrink-0 animate-spin"
        :class="stripTextClass"
        :stroke-width="2"
      />
      <AlertTriangle
        v-else-if="isError || hasWarning"
        class="h-3 w-3 shrink-0"
        :class="stripTextClass"
        :stroke-width="2"
      />
      <WifiOff
        v-else-if="!isConnected"
        class="h-3 w-3 shrink-0 text-muted-foreground/60"
        :stroke-width="2"
      />

      <!-- Status label (reconnecting / error) -->
      <span v-if="isReconnecting || isError" class="shrink-0 font-medium" :class="stripTextClass">
        {{ isError ? t('controller.strip.error') : t('controller.strip.reconnecting') }}
      </span>
      <!-- Pending elsewhere pill -->
      <span
        v-else-if="pendingElsewhere.length"
        class="shrink-0 font-medium text-warning"
      >
        {{ t('controller.browser.pendingElsewhere', pendingElsewhere.length) }}
      </span>
      <!-- Notice summary (truncated) -->
      <span v-else-if="notice" class="truncate font-medium text-foreground/70">
        {{ notice }}
      </span>

      <!-- Context meter (compact) -->
      <template v-if="contextTokens > 0">
        <span class="font-mono tabular-nums shrink-0" :class="contextTextClass">
          {{ formatTokensShort(contextTokens) }}
        </span>
        <div class="h-1 w-16 max-w-24 flex-shrink-0 overflow-hidden rounded-full bg-black/10 dark:bg-white/10">
          <div
            class="h-full rounded-full transition-[width] duration-300"
            :class="contextBarClass"
            :style="{ width: contextPct + '%' }"
          />
        </div>
        <span class="font-mono tabular-nums shrink-0" :class="contextTextClass">
          {{ contextPct }}%
        </span>
      </template>

      <!-- 5-hour usage -->
      <span v-if="fiveHourText" class="font-mono tabular-nums shrink-0 text-subtle-foreground">
        {{ fiveHourText }}
      </span>

      <!-- Undecodable frames (count) -->
      <span
        v-if="decodeErrors"
        class="inline-flex items-center gap-0.5 shrink-0 font-mono tabular-nums text-warning"
        :title="t('controller.session.decodeErrorsTitle')"
      >
        <AlertTriangle class="h-3 w-3" :stroke-width="2" />{{ decodeErrors }}
      </span>

      <!-- Spacer + chevron -->
      <ChevronDown
        class="ml-auto h-3 w-3 shrink-0 text-muted-foreground/60 transition-transform duration-200"
        :class="{ 'rotate-180': expanded }"
        :stroke-width="2"
      />
    </button>

    <!-- Expanded detail panel -->
    <div v-if="expanded" class="bg-muted/10">
      <!-- Plan usage rows -->
      <SessionPlanUsageBar
        :claude="claude"
        :codex="codex"
        :claude-account="claudeAccount"
        :claude-accounts="claudeAccounts"
      />

      <!-- Pending elsewhere -->
      <button
        v-if="pendingElsewhere.length"
        class="w-full px-3 py-1.5 text-xs flex items-center justify-center gap-2 bg-warning/15 text-warning hover:bg-warning/25 transition-colors cursor-pointer"
        @click="emit('openInbox')"
      >
        <AlertTriangle class="h-3.5 w-3.5" :stroke-width="2" />
        {{ t('controller.browser.pendingElsewhere', pendingElsewhere.length) }}
      </button>

      <!-- Reconnect / error message -->
      <div
        v-if="lastError && !isConnected"
        class="px-3 py-1.5 text-xs text-center"
        :class="isError ? 'bg-destructive/15 text-destructive' : 'bg-warning/15 text-warning'"
      >
        {{ lastError }}
      </div>

      <!-- Undecodable frames -->
      <div v-if="decodeErrors" class="px-3 py-1.5 text-xs text-center bg-warning/15 text-warning">
        {{ t('controller.strip.decodeErrors', { count: decodeErrors }) }}
      </div>

      <!-- Host advisory / notice -->
      <div
        v-if="notice"
        class="px-3 py-1.5 text-xs text-center bg-muted/60 text-foreground/70 flex items-center justify-center gap-2"
      >
        {{ notice }}
        <button
          type="button"
          class="relative text-subtle-foreground hover:text-foreground before:absolute before:-inset-4"
          :aria-label="t('controller.data.dismiss')"
          @click.stop="dismissNotice"
        >
          <X class="h-3 w-3" :stroke-width="2" />
        </button>
      </div>
    </div>
  </div>
</template>
