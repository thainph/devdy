<script lang="ts">
// Truly module-level (a plain <script>, not <script setup>, whose top-level
// variables are per instance), so it survives remounts for the whole life of
// this webview (see the startup probe below).
let startupProbed = false
</script>

<script setup lang="ts">
import { computed, onMounted, onUnmounted } from 'vue'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { useBudgetStore } from '@/stores/budget'
import { useAppSettingsStore } from '@/stores/appSettings'
import { useClaudeAccountsStore, type ClaudeAccount } from '@/stores/claudeAccounts'
import { useCodexAccountsStore, type CodexAccount } from '@/stores/codexAccounts'
import { codexPlanLabel } from '@/lib/codexAccounts'
import { IS_SESSION_WINDOW } from '@/lib/windowMode'
import { visibleInterval } from '@/lib/visibleInterval'
import BudgetBadgeView, { type ProviderView } from './BudgetBadgeView.vue'

const budget = useBudgetStore()
const app = useAppSettingsStore()
const claudeAccounts = useClaudeAccountsStore()
const codexAccounts = useCodexAccountsStore()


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

/** Build a badge row from one managed Codex account's own usage snapshot. */
function codexAccountView(acc: CodexAccount): ProviderView {
  const b = codexAccounts.budgets[acc.id]
  const source = b?.source ?? 'disabled'
  const planSuffix = acc.plan_type ? ` · ${codexPlanLabel(acc.plan_type)}` : ''
  const refreshError = codexAccounts.usageErrors[acc.id] ?? null
  return {
    key: `codex:${acc.id}`,
    kind: 'codex',
    label: `${acc.label}${planSuffix}`,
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
    refreshing: codexAccounts.refreshingUsage[acc.id] ?? false,
    refreshError,
    refreshUnavailable: refreshError?.includes('without a fresh usage snapshot') ?? false,
    onRefresh: () => codexAccounts.refreshUsage(acc.id),
  }
}

// One Claude row per managed account; fall back to the single global Claude row
// when no accounts are configured (legacy `plan_usage` snapshot).
// One Codex row per managed account; fall back to the single global Codex row.
const views = computed<ProviderView[]>(() => {
  const claudeRows = claudeAccounts.accounts.length > 0
    ? claudeAccounts.accounts.map(claudeAccountView)
    : [claudeView.value]
  const codexRows = codexAccounts.accounts.length > 0
    ? codexAccounts.accounts.map(codexAccountView)
    : [codexView.value]
  return [...claudeRows, ...codexRows]
})


let stopTimer: (() => void) | null = null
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
  // Load managed Claude accounts + each account's cached usage snapshot so the
  // badge can render one row per account. Live per-account probes happen on
  // demand via each row's refresh button (no auto fan-out on startup).
  await Promise.all([budget.refresh(), budget.refreshCodex(), claudeAccounts.fetch(), codexAccounts.fetch()])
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
  // Immediately when a sidecar / watcher persists a fresh snapshot during a run.
  const offPlan = await listen<{ provider?: string; account_id?: string }>('plan_usage_updated', (e) => {
    if (e.payload?.provider === 'codex') queueRefresh({ codex: true, accounts: true })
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
  await Promise.all([
    ...claudeAccounts.accounts
      .filter(a => !claudeAccounts.refreshingUsage[a.id])
      .map(a => claudeAccounts.fetchBudget(a.id)),
    ...codexAccounts.accounts
      .filter(a => !codexAccounts.refreshingUsage[a.id])
      .map(a => codexAccounts.fetchBudget(a.id)),
  ])
}

onUnmounted(() => {
  disposed = true
  stopTimer?.()
  if (coalesceTimer) clearTimeout(coalesceTimer)
  if (unlistenPlanUsage) unlistenPlanUsage()
  if (unlistenBudgetStatus) unlistenBudgetStatus()
  stopTimer = null
  coalesceTimer = null
  unlistenPlanUsage = unlistenBudgetStatus = null
})
// The badge shows real plan usage only, so it no longer reacts to the Usage
// budget settings — those only gate run-blocking. Fresh % arrives via the
// per-run snapshot capture, the startup probe, and the 60s poll above.
</script>

<template>
  <BudgetBadgeView :providers="views" />
</template>
