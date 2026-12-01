<script lang="ts">
// Truly module-level (a plain <script>, not <script setup>, whose top-level
// variables are per instance), so it survives remounts for the whole life of
// this webview (see the startup probe below).
let startupProbed = false
</script>

<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { AlertTriangle, RefreshCw, Star } from 'lucide-vue-next'
import { useBudgetStore } from '@/stores/budget'
import { useAppSettingsStore } from '@/stores/appSettings'
import { useClaudeAccountsStore, type ClaudeAccount } from '@/stores/claudeAccounts'
import { IS_SESSION_WINDOW } from '@/lib/windowMode'
import { visibleInterval } from '@/lib/visibleInterval'

const { t } = useI18n()
const budget = useBudgetStore()
const app = useAppSettingsStore()
const claudeAccounts = useClaudeAccountsStore()
const now = ref(Date.now())

const PERIOD_LABEL = computed<Record<string, string>>(() => ({
  week: t('misc.budget.thisWeek'),
  '5h': t('misc.budget.last5h'),
}))

/** A single provider's verdict flattened for the row renderer. */
interface ProviderView {
  /** Unique row id (e.g. `claude:<accountId>` or `codex`). */
  key: string
  /** Provider family, drives copy/hints (a Claude account vs Codex). */
  kind: 'claude' | 'codex'
  label: string
  /** The default managed Claude account (new sessions run on it). */
  isDefault?: boolean
  source: 'plan' | 'disabled'
  hasPlan: boolean
  enabled: boolean
  period: string
  percent: number
  isWarning: boolean
  isOver: boolean
  reset: string | null
  capturedAt: string | null
  isStale: boolean
  rolledOver: boolean
  hasStatus: boolean
  refreshing: boolean
  refreshError: string | null
  refreshUnavailable: boolean
  onRefresh: () => void
}

const claudeView = computed<ProviderView>(() => ({
  key: 'claude',
  kind: 'claude',
  label: 'Claude',
  source: budget.source,
  hasPlan: budget.hasPlan,
  enabled: budget.enabled,
  period: budget.period,
  percent: budget.percent,
  isWarning: budget.isWarning,
  isOver: budget.isOver,
  reset: budget.reset,
  capturedAt: budget.capturedAt,
  isStale: budget.isStale,
  rolledOver: budget.rolledOver,
  hasStatus: budget.status != null,
  refreshing: budget.refreshingPlan,
  refreshError: budget.refreshError,
  refreshUnavailable: budget.refreshUnavailable,
  onRefresh: () => budget.refreshPlanUsage({ reason: 'manual', force: true }),
}))

const codexView = computed<ProviderView>(() => ({
  key: 'codex',
  kind: 'codex',
  label: 'Codex',
  source: budget.codexSource,
  hasPlan: budget.codexHasPlan,
  enabled: budget.codexEnabled,
  period: budget.codexPeriod,
  percent: budget.codexPercent,
  isWarning: budget.codexIsWarning,
  isOver: budget.codexIsOver,
  reset: budget.codexReset,
  capturedAt: budget.codexCapturedAt,
  isStale: budget.codexIsStale,
  rolledOver: budget.codexRolledOver,
  hasStatus: budget.codexStatus != null,
  refreshing: budget.refreshingCodexPlan,
  refreshError: budget.codexRefreshError,
  refreshUnavailable: budget.codexRefreshUnavailable,
  onRefresh: () => budget.refreshCodexPlanUsage({ reason: 'manual', force: true }),
}))

/** Build a badge row from one managed Claude account's own usage snapshot. */
function claudeAccountView(acc: ClaudeAccount): ProviderView {
  const b = claudeAccounts.budgets[acc.id]
  const source = b?.source ?? 'disabled'
  const refreshError = claudeAccounts.usageErrors[acc.id] ?? null
  return {
    key: `claude:${acc.id}`,
    kind: 'claude',
    label: acc.label,
    isDefault: acc.is_default,
    source,
    hasPlan: source === 'plan',
    enabled: source !== 'disabled',
    period: b?.period ?? 'week',
    percent: b?.percent ?? 0,
    isWarning: b?.is_warning ?? false,
    isOver: b?.is_over ?? false,
    reset: b?.reset ?? null,
    capturedAt: b?.captured_at ?? null,
    isStale: b?.is_stale ?? false,
    rolledOver: b?.rolled_over ?? false,
    hasStatus: b != null,
    refreshing: claudeAccounts.refreshingUsage[acc.id] ?? false,
    refreshError,
    refreshUnavailable: refreshError?.includes('without a fresh usage snapshot') ?? false,
    onRefresh: () => claudeAccounts.refreshUsage(acc.id),
  }
}

// One Claude row per managed account; fall back to the single global Claude row
// when no accounts are configured (legacy `plan_usage` snapshot). Codex last.
const views = computed<ProviderView[]>(() => {
  const claudeRows = claudeAccounts.accounts.length > 0
    ? claudeAccounts.accounts.map(claudeAccountView)
    : [claudeView.value]
  return [...claudeRows, codexView.value]
})

function resetText(v: ProviderView): string {
  if (!v.reset) return v.period === '5h' && !v.hasPlan ? t('misc.budget.rolling5h') : ''
  const ms = new Date(v.reset).getTime() - now.value
  if (ms <= 0) return t('misc.budget.resetsSoon')
  const totalMinutes = Math.max(1, Math.ceil(ms / 60_000))
  const days = Math.floor(totalMinutes / 1440)
  const hours = Math.floor((totalMinutes % 1440) / 60)
  const minutes = totalMinutes % 60
  if (days > 0) return hours > 0 ? t('misc.budget.resetsInDaysHours', { days, hours }) : t('misc.budget.resetsInDays', { days })
  if (hours > 0) return minutes > 0 ? t('misc.budget.resetsInHoursMins', { hours, minutes }) : t('misc.budget.resetsInHours', { hours })
  return t('misc.budget.resetsInMins', { minutes })
}

function elapsedText(iso: string | null): string {
  if (!iso) return ''
  const ms = Math.max(0, now.value - new Date(iso).getTime())
  const totalMinutes = Math.max(1, Math.floor(ms / 60_000))
  if (totalMinutes < 60) return t('misc.budget.agoMins', { minutes: totalMinutes })
  const hours = Math.floor(totalMinutes / 60)
  const minutes = totalMinutes % 60
  if (hours < 24) return minutes > 0 ? t('misc.budget.agoHoursMins', { hours, minutes }) : t('misc.budget.agoHours', { hours })
  const days = Math.floor(hours / 24)
  return t('misc.budget.agoDays', { days })
}

function tone(v: ProviderView): 'over' | 'warning' | 'stale' | 'ok' | 'neutral' {
  if (!v.hasStatus) return 'neutral'
  // Real usage severity wins — a genuine near/over-limit must always show, even
  // if the last refresh failed.
  if (v.isOver) return 'over'
  if (v.isWarning) return 'warning'
  // A failed refresh with stale data is a data-freshness issue, NOT a usage
  // warning. Render it quietly (no amber, no alert icon) so a low % like 3%
  // doesn't masquerade as "approaching limit".
  if (v.refreshError && !v.refreshUnavailable && v.isStale) return 'stale'
  if (v.enabled) return 'ok'
  return 'neutral'
}

// ── dense-pill presentation ────────────────────────────────────────────────
// Tone → colour classes. Only warning/over tint the whole row (to draw the eye);
// ok/neutral stay quiet and let the dot + bar carry the state.
const TONE_ROW: Record<string, string> = {
  over: 'border-destructive/40 bg-destructive/10 text-destructive',
  warning: 'border-warning/40 bg-warning/10 text-warning',
  // Stale reads like ok/neutral (quiet) — freshness is conveyed by the tooltip
  // and the refresh button, not by an alarming colour.
  stale: 'border-border/60 bg-muted/30 text-muted-foreground',
  ok: 'border-border/60 bg-muted/30 text-foreground',
  neutral: 'border-border/60 bg-muted/30 text-muted-foreground',
}
// Leading dot for the quiet tones. Warning/over swap it for an alert icon, so
// severity survives even where the tint is hard to spot (small chip, light bg).
const TONE_DOT: Record<string, string> = {
  over: 'bg-destructive',
  warning: 'bg-warning',
  stale: 'bg-muted-foreground/40',
  ok: 'bg-success',
  neutral: 'bg-muted-foreground/30',
}
/** True when we have a real usage % to render as number. */
function hasMeter(v: ProviderView): boolean {
  return v.hasStatus && v.enabled
}

/** Compact reset label for the dense row, e.g. "2h10m", "3d", "45m". */
function resetShort(v: ProviderView): string {
  if (!v.reset) return ''
  const ms = new Date(v.reset).getTime() - now.value
  if (ms <= 0) return t('misc.budget.soon')
  const totalMinutes = Math.max(1, Math.ceil(ms / 60_000))
  const days = Math.floor(totalMinutes / 1440)
  const hours = Math.floor((totalMinutes % 1440) / 60)
  const minutes = totalMinutes % 60
  if (days > 0) return hours > 0 ? `${days}d${hours}h` : `${days}d`
  if (hours > 0) return minutes > 0 ? `${hours}h${minutes}m` : `${hours}h`
  return `${minutes}m`
}

/** Short text shown in place of the meter when there's no usage % yet. */
function compactStatus(v: ProviderView): string {
  if (v.refreshing) return t('misc.budget.checking')
  if (v.refreshError && !v.refreshUnavailable) return t('misc.budget.refreshFailed')
  return t('misc.budget.noPlanUsage')
}

/** Full context for the hover tooltip, since the dense row hides most of it. */
function tooltip(v: ProviderView): string {
  return `${titleFor(v)} — ${heading(v)} · ${detail(v)}`
}

function heading(v: ProviderView): string {
  if (!v.hasStatus) return v.refreshing ? t('misc.budget.refreshingUsage') : t('misc.budget.usageStatus')
  if (v.hasPlan) {
    if (v.isOver) return t('misc.budget.planLimitReached')
    if (v.rolledOver) return t('misc.budget.planWindowReset')
    const base = t('misc.budget.percentOfPlan', { percent: v.percent })
    return v.isStale && !v.refreshing ? t('misc.budget.cached', { base }) : base
  }
  return t('misc.budget.noPlanUsageYet')
}

function detail(v: ProviderView): string {
  const updatesHint = v.kind === 'codex' ? t('misc.budget.updatesCodex') : t('misc.budget.updatesClaude')
  const fetchingHint = v.kind === 'codex' ? t('misc.budget.fetchingCodex') : t('misc.budget.fetchingClaude')
  const noData = v.refreshError && !v.refreshUnavailable
    ? t('misc.budget.refreshFailedReason', { error: v.refreshError })
    : t('misc.budget.noPlanCaptured')
  if (!v.hasStatus) return v.refreshing ? fetchingHint : noData
  if (v.hasPlan) {
    const parts = [PERIOD_LABEL.value[v.period] ?? v.period]
    const rt = resetText(v)
    if (rt) parts.push(rt)
    if (v.refreshing) {
      parts.push(t('misc.budget.refreshing'))
    } else if (v.rolledOver) {
      parts.push(t('misc.budget.runOnceToRefresh'))
    } else {
      const captured = elapsedText(v.capturedAt)
      if (captured) parts.push(v.isStale ? t('misc.budget.lastCaptured', { ago: captured }) : t('misc.budget.asOf', { ago: captured }))
      if (v.isStale) parts.push(updatesHint)
    }
    if (v.refreshError && !v.refreshUnavailable) parts.push(t('misc.budget.refreshFailedReason', { error: v.refreshError }))
    return parts.join(' · ')
  }
  return v.refreshing ? fetchingHint : noData
}

function titleFor(v: ProviderView): string {
  const title = baseTitle(v)
  return v.isDefault ? `${title} (${t('misc.budget.defaultAccount')})` : title
}

function baseTitle(v: ProviderView): string {
  if (v.hasPlan) return t('misc.budget.planUsageTitle', { label: v.label, period: PERIOD_LABEL.value[v.period] ?? v.period })
  return t('misc.budget.usageStatusTitle', { label: v.label })
}

let stopTimer: (() => void) | null = null
let stopClock: (() => void) | null = null
let unlistenPlanUsage: UnlistenFn | null = null
let unlistenBudgetStatus: UnlistenFn | null = null
// onMounted awaits several IPC calls before wiring timers/listeners. RunView
// remounts this badge on every project switch, so it can be unmounted mid-setup;
// every step after an await re-checks this and tears down what it just made.
let disposed = false

// Event bursts (several runs capturing usage at once, a probe writing both
// providers) would otherwise each fan out into a refresh + per-account DB reads.
// Coalesce into one trailing refresh per second, remembering what was asked.
const EVENT_COALESCE_MS = 1_000
let pendingClaude = false
let pendingCodex = false
let pendingAccounts = false
let coalesceTimer: ReturnType<typeof setTimeout> | null = null

function flushPendingRefresh() {
  coalesceTimer = null
  if (disposed) return
  if (pendingClaude && !budget.refreshingPlan) budget.refresh()
  if (pendingCodex && !budget.refreshingCodexPlan) budget.refreshCodex()
  if (pendingAccounts) void refreshAccountBudgets()
  pendingClaude = pendingCodex = pendingAccounts = false
}

function queueRefresh(opts: { claude?: boolean; codex?: boolean; accounts?: boolean }) {
  if (opts.claude) pendingClaude = true
  if (opts.codex) pendingCodex = true
  if (opts.accounts) pendingAccounts = true
  if (!coalesceTimer) coalesceTimer = setTimeout(flushPendingRefresh, EVENT_COALESCE_MS)
}

onMounted(async () => {
  await app.ensureLoaded()
  if (disposed) return
  now.value = Date.now()
  // Load managed Claude accounts + each account's cached usage snapshot so the
  // badge can render one row per account. Live per-account probes happen on
  // demand via each row's refresh button (no auto fan-out on startup).
  await Promise.all([budget.refresh(), budget.refreshCodex(), claudeAccounts.fetch()])
  if (disposed) return
  // The only automatic probes: one per provider on startup. Afterwards the % is
  // kept fresh by the piggybacked capture on every run (Claude /usage, Codex
  // rate-limits) or by the manual refresh button — no background polling.
  //
  // Guarded by a module-level flag because this badge now lives in RunView, not
  // the sidebar: it mounts again on every project switch, and a forced probe
  // shells out to the `claude` / `codex` CLI. Without the guard, hopping
  // between projects would re-probe both providers every time. A session pop-out
  // never probes: each is its own webview (a fresh flag), so opening sessions
  // would otherwise shell out to both CLIs every time. It reads the snapshots
  // the main window's probe and every run's capture write.
  if (!startupProbed && !IS_SESSION_WINDOW) {
    startupProbed = true
    budget.refreshPlanUsage({ reason: 'startup', force: true })
    budget.refreshCodexPlanUsage({ reason: 'startup', force: true })
  }
  // Local IPC only (no engine call): recompute is_stale / rolled_over against
  // the clock, and pick up snapshots written by runs. Both sleep while the
  // window is hidden and catch up as soon as it's shown again.
  stopTimer = visibleInterval(() => {
    budget.refresh()
    budget.refreshCodex()
    // Re-read each managed account's snapshot (local DB reads only) so per-run
    // captures and window rollovers surface without a manual refresh.
    void refreshAccountBudgets()
  }, 60_000)
  stopClock = visibleInterval(() => { now.value = Date.now() }, 30_000)
  // Immediately when a sidecar / watcher persists a fresh snapshot during a run.
  const offPlan = await listen<{ provider?: string }>('plan_usage_updated', (e) => {
    if (e.payload?.provider === 'codex') queueRefresh({ codex: true })
    else queueRefresh({ claude: true, accounts: true })
  })
  if (disposed) { offPlan(); return }
  unlistenPlanUsage = offPlan
  const offBudget = await listen('budget_status_updated', () => {
    queueRefresh({ claude: true, codex: true, accounts: true })
  })
  if (disposed) { offBudget(); return }
  unlistenBudgetStatus = offBudget
})

/** Re-read every managed account's cached usage snapshot (skips rows mid-probe). */
async function refreshAccountBudgets() {
  await Promise.all(
    claudeAccounts.accounts
      .filter(a => !claudeAccounts.refreshingUsage[a.id])
      .map(a => claudeAccounts.fetchBudget(a.id)),
  )
}

onUnmounted(() => {
  disposed = true
  stopTimer?.()
  stopClock?.()
  if (coalesceTimer) clearTimeout(coalesceTimer)
  if (unlistenPlanUsage) unlistenPlanUsage()
  if (unlistenBudgetStatus) unlistenBudgetStatus()
  stopTimer = stopClock = null
  coalesceTimer = null
  unlistenPlanUsage = unlistenBudgetStatus = null
})
// The badge shows real plan usage only, so it no longer reacts to the Usage
// budget settings — those only gate run-blocking. Fresh % arrives via the
// per-run snapshot capture, the startup probe, and the 60s poll above.
</script>

<template>
  <!-- Inline chips, sized to ride on the composer's usage row next to the
       session context meter (see RunView). Horizontal, not stacked: that row
       has width to spare and no height to spare. In a narrow pane they wrap
       rather than scroll sideways. -->
  <div class="flex flex-wrap items-center gap-1.5 min-w-0">
    <div
      v-for="v in views"
      :key="v.key"
      class="group relative flex h-[19px] shrink-0 items-center gap-1.5 rounded-full border pl-1.5 pr-2 text-2xs leading-tight transition-colors"
      :class="TONE_ROW[tone(v)]"
      :title="tooltip(v)"
    >
      <!-- status indicator: alert icon when warning/over, quiet dot otherwise -->
      <AlertTriangle
        v-if="tone(v) === 'over' || tone(v) === 'warning'"
        class="h-2.5 w-2.5 shrink-0"
        :stroke-width="2.5"
      />
      <span v-else class="h-1.5 w-1.5 shrink-0 rounded-full" :class="TONE_DOT[tone(v)]" />

      <!-- provider label (account name for Claude rows), shortened; full name in tooltip -->
      <span class="max-w-[48px] shrink-0 truncate font-medium opacity-80">{{ v.label }}</span>
      <!-- the default account: marked here instead of being sorted first, so the order stays put -->
      <Star
        v-if="v.isDefault"
        class="-ml-1 h-2.5 w-2.5 shrink-0 fill-current opacity-70"
        :stroke-width="2"
        :aria-label="t('misc.budget.defaultAccount')"
      />

      <!-- meter: just the percent; the bar still lives in the tooltip -->
      <span v-if="hasMeter(v)" class="shrink-0 font-mono font-semibold tabular-nums">{{ v.percent }}%</span>
      <!-- otherwise a muted status in place of the meter -->
      <span v-else class="max-w-[72px] shrink-0 truncate font-mono opacity-60">{{ compactStatus(v) }}</span>

      <!-- right slot: compact reset time; swaps to the refresh button on hover / while refreshing -->
      <div class="relative h-3 w-8 shrink-0">
        <span
          class="absolute inset-0 flex items-center justify-end font-mono tabular-nums opacity-60 transition-opacity"
          :class="v.refreshing ? 'opacity-0' : 'group-hover:opacity-0 group-focus-within:opacity-0'"
        >{{ hasMeter(v) ? resetShort(v) : '' }}</span>
        <button
          type="button"
          class="absolute inset-0 flex items-center justify-end rounded transition-opacity focus-visible:opacity-100 focus-visible:outline-none"
          :class="v.refreshing ? 'opacity-100' : 'cursor-pointer opacity-0 group-hover:opacity-100 group-focus-within:opacity-100'"
          :disabled="v.refreshing"
          :aria-label="t('misc.budget.refreshUsage', { label: v.label })"
          :title="t('misc.budget.refreshUsageTitle', { label: v.label })"
          @click="v.onRefresh"
        >
          <RefreshCw class="h-3 w-3" :class="{ 'animate-spin': v.refreshing }" :stroke-width="2" />
        </button>
      </div>
    </div>
  </div>
</template>
