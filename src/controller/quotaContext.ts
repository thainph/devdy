/**
 * Quota for every Controller screen (P17): the plan-usage numbers mirrored in
 * the run store, shaped by `@/lib/controllerQuota`, plus the Refresh request.
 * App provides one context and hosts the one quota sheet; the header pill, the
 * session's status-line strip and the first tab's card ({@link QuotaIndicator},
 * {@link QuotaCompactCard}) inject it and open that sheet.
 */
import { computed, onScopeDispose, ref, watch, type ComputedRef, type InjectionKey, type Ref } from 'vue'
import {
  hasQuotaData,
  noteQuotaSamples,
  quotaRefreshStep,
  quotaAccounts,
  type QuotaAccountView,
  type QuotaInput,
  type QuotaRefreshEvent,
  type QuotaRefreshPhase,
} from '@/lib/controllerQuota'
import type { QuotaSample } from '@/lib/runtimeDashboard'
import type { SendCommand } from './dataStore'
import { listPlanUsageCmd } from './protocol.ts'
import type { RunStoreState } from './runStore'

/** Give up on a refresh the Host never finished (a lost frame, an old Host). */
const REFRESH_TIMEOUT_MS = 25_000
/** Countdowns and "updated X ago" tick at this pace. */
const CLOCK_MS = 30_000

export interface QuotaContext {
  /** Every account, in the Host's order. */
  accounts: ComputedRef<QuotaAccountView[]>
  /** The clock countdowns are measured against (ticks every 30 s). */
  now: Ref<number>
  /** A refresh is under way (asked here, or the Host is probing). */
  refreshing: ComputedRef<boolean>
  /** Ask the Host for fresh numbers (it rate-limits the probes). */
  refresh: () => void
  /** Some account has numbers (else the quota surfaces stay hidden). */
  hasData: ComputedRef<boolean>
  /** The quota sheet is open (App renders it). */
  sheetOpen: Ref<boolean>
  /** The open session's context window, shown on top of the sheet (null on the tabs). */
  sessionContext: Ref<SessionContextInfo | null>
}

export interface SessionContextInfo {
  used: string
  limit: string
  pct: number
  tone: 'ok' | 'warn' | 'over'
}

export const QUOTA_KEY: InjectionKey<QuotaContext> = Symbol('controller-quota')

type PlanState = Pick<
  RunStoreState,
  | 'claudeAccounts'
  | 'claudeBudget'
  | 'claudeWindows'
  | 'claudeAccount'
  | 'codexBudget'
  | 'codexWindows'
  | 'planRefreshing'
  | 'planReceivedAt'
>

/** `engine`: the open run's engine (null on the tabs), to mark Codex in use. */
export function createQuotaContext(state: PlanState, engine: () => string | null, send: SendCommand): QuotaContext {
  const now = ref(Date.now())
  const clock = setInterval(() => (now.value = Date.now()), CLOCK_MS)
  const samples = ref<Record<string, QuotaSample[]>>({})

  const input = computed<QuotaInput>(() => ({
    claudeAccounts: state.claudeAccounts,
    claude: state.claudeBudget,
    claudeWindows: state.claudeWindows,
    claudeAccount: state.claudeAccount,
    codex: state.codexBudget,
    codexWindows: state.codexWindows,
    engine: engine(),
  }))
  const accounts = computed(() => quotaAccounts(input.value, now.value, samples.value))

  // Remember each frame's 5-hour readings for the pace forecast.
  watch(
    () => state.planReceivedAt,
    (at) => {
      if (!at) return
      now.value = at
      samples.value = noteQuotaSamples(samples.value, quotaAccounts(input.value, at), at)
    },
  )

  const phase = ref<QuotaRefreshPhase>('idle')
  const requested = computed(() => phase.value !== 'idle')
  let timeout: ReturnType<typeof setTimeout> | null = null
  function step(ev: QuotaRefreshEvent): void {
    phase.value = quotaRefreshStep(phase.value, ev)
    if (phase.value === 'idle' && timeout) {
      clearTimeout(timeout)
      timeout = null
    }
  }
  // Only a frame after the ack can end a refresh that is probing.
  watch(
    () => state.planReceivedAt,
    () => step({ kind: 'frame', refreshing: state.planRefreshing }),
  )

  function refresh(): void {
    if (requested.value || state.planRefreshing) return
    const sent = send(listPlanUsageCmd(true), (ok) => step({ kind: 'ack', ok, refreshing: state.planRefreshing }))
    if (!sent) return
    phase.value = 'sent'
    timeout = setTimeout(() => {
      timeout = null
      phase.value = 'idle'
    }, REFRESH_TIMEOUT_MS)
  }

  onScopeDispose(() => {
    clearInterval(clock)
    if (timeout) clearTimeout(timeout)
  })

  return {
    accounts,
    now,
    refreshing: computed(() => requested.value || state.planRefreshing),
    refresh,
    hasData: computed(() => hasQuotaData(accounts.value)),
    sheetOpen: ref(false),
    sessionContext: ref(null),
  }
}
