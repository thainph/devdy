// Remote Control quota (phone controller): the plan-usage numbers the Host
// sends in `plan_usage` frames, shaped for the header pill (P17a), the quota
// sheet (P17b) and the first-tab card (P17c). Pure (no Vue / `@/`) so node:test
// can import it; the wire types are restated structurally for the same reason.

import { pushQuotaSample, quotaForecast, type QuotaForecast, type QuotaSample } from './runtimeDashboard.ts'

export type QuotaTone = 'ok' | 'warning' | 'over' | 'none'

/** One plan window (Host `stats::PlanWindowStatus`). */
export interface QuotaWindowIn {
  percent: number
  is_warning: boolean
  is_over: boolean
  reset?: string | null
  captured_at?: string | null
  is_stale: boolean
  rolled_over?: boolean
}

export interface QuotaWindowsIn {
  five_hour?: QuotaWindowIn | null
  week?: QuotaWindowIn | null
  plan?: string | null
}

/** The single-window verdict an older Host sends (`stats::BudgetStatus`). */
export interface QuotaBudgetIn {
  source: string
  period: string
  percent: number
  is_warning: boolean
  is_over: boolean
  reset?: string | null
  captured_at?: string | null
  is_stale: boolean
  rolled_over?: boolean
}

export interface QuotaAccountIn {
  id: string
  label: string
  active: boolean
  budget?: QuotaBudgetIn | null
  windows?: QuotaWindowsIn | null
}

export interface QuotaInput {
  claudeAccounts: QuotaAccountIn[]
  claude: QuotaBudgetIn | null
  claudeWindows?: QuotaWindowsIn | null
  /** Label of the run's Claude account (an older Host / no managed accounts). */
  claudeAccount?: string | null
  codexAccounts?: QuotaAccountIn[]
  codex: QuotaBudgetIn | null
  codexWindows?: QuotaWindowsIn | null
  /** The run in view's engine: a Codex run marks Codex as the account in use. */
  engine?: string | null
}

export interface QuotaWindowView {
  /** As reported (may exceed 100). */
  percent: number
  /** 0–100, for bar widths. */
  fill: number
  tone: QuotaTone
  /** Epoch ms of the reset, or null. */
  resetAt: number | null
  rolledOver: boolean
}

export interface QuotaAccountView {
  key: string
  label: string
  engine: 'claude' | 'codex'
  /** Subscription tier ('max', 'pro', …) when known. */
  plan: string | null
  /** The account the run in view executes with. */
  active: boolean
  five: QuotaWindowView | null
  week: QuotaWindowView | null
  /** When the numbers were captured (epoch ms), or null. */
  capturedAt: number | null
  stale: boolean
  /** Worst of the two windows. */
  tone: QuotaTone
  /** 100 − the fuller window, or null without data. */
  headroom: number | null
  /** The 5-hour window's run-out forecast at the current pace. */
  forecast: QuotaForecast
}

function time(iso: string | null | undefined): number | null {
  if (!iso) return null
  const t = Date.parse(iso)
  return Number.isNaN(t) ? null : t
}

export function windowTone(w: Pick<QuotaWindowIn, 'is_warning' | 'is_over'> | null | undefined): QuotaTone {
  if (!w) return 'none'
  if (w.is_over) return 'over'
  if (w.is_warning) return 'warning'
  return 'ok'
}

const RANK: Record<QuotaTone, number> = { none: 0, ok: 1, warning: 2, over: 3 }

export function worstTone(tones: readonly QuotaTone[]): QuotaTone {
  return tones.reduce<QuotaTone>((a, b) => (RANK[b] > RANK[a] ? b : a), 'none')
}

function view(w: QuotaWindowIn | null | undefined): QuotaWindowView | null {
  if (!w || !Number.isFinite(w.percent)) return null
  const percent = Math.max(0, Math.round(w.percent))
  return {
    percent,
    fill: Math.min(100, percent),
    tone: windowTone(w),
    resetAt: time(w.reset),
    rolledOver: w.rolled_over === true,
  }
}

/** Both windows from the new fields, else the one window an older Host sent. */
function windowsOf(
  windows: QuotaWindowsIn | null | undefined,
  budget: QuotaBudgetIn | null | undefined,
): { five: QuotaWindowIn | null; week: QuotaWindowIn | null } {
  if (windows && (windows.five_hour || windows.week)) {
    return { five: windows.five_hour ?? null, week: windows.week ?? null }
  }
  if (!budget || budget.source !== 'plan') return { five: null, week: null }
  return budget.period === '5h' ? { five: budget, week: null } : { five: null, week: budget }
}

function account(
  key: string,
  label: string,
  engine: 'claude' | 'codex',
  active: boolean,
  windows: QuotaWindowsIn | null | undefined,
  budget: QuotaBudgetIn | null | undefined,
  now: number,
  samples: readonly QuotaSample[],
): QuotaAccountView {
  const w = windowsOf(windows, budget)
  const five = view(w.five)
  const week = view(w.week)
  const present = [w.five, w.week].filter((x): x is QuotaWindowIn => !!x)
  const captured = present.map((x) => time(x.captured_at)).filter((x): x is number => x !== null)
  const fuller = Math.max(...[five, week].filter((x): x is QuotaWindowView => !!x).map((x) => x.percent), -1)
  const fivePct = five && !five.rolledOver ? five.percent : null
  return {
    key,
    label,
    engine,
    plan: windows?.plan?.trim() || null,
    active,
    five,
    week,
    capturedAt: captured.length ? Math.max(...captured) : null,
    stale: present.some((x) => x.is_stale),
    tone: worstTone([five?.tone ?? 'none', week?.tone ?? 'none']),
    headroom: fuller < 0 ? null : Math.max(0, 100 - fuller),
    forecast: quotaForecast(fivePct, five?.resetAt ?? null, samples, now),
  }
}

/**
 * Every account the Host reported, in the Host's order (Claude accounts —
 * default first — then Codex). An older Host without the account list gives
 * one Claude row labelled with the run's account. `samples` (by account key)
 * sharpen the 5-hour forecast; without them it uses the window's average pace.
 */
export function quotaAccounts(
  input: QuotaInput,
  now: number,
  samples: Readonly<Record<string, readonly QuotaSample[]>> = {},
): QuotaAccountView[] {
  const codexRun = input.engine === 'codex'
  const claude = input.claudeAccounts.length
    ? input.claudeAccounts.map((a) =>
        account(`claude:${a.id}`, a.label, 'claude', a.active && !codexRun, a.windows, a.budget, now, samples[`claude:${a.id}`] ?? []),
      )
    : [
        account(
          'claude',
          input.claudeAccount?.trim() || 'Claude',
          'claude',
          !codexRun,
          input.claudeWindows,
          input.claude,
          now,
          samples.claude ?? [],
        ),
      ]
  const codex = input.codexAccounts?.length
    ? input.codexAccounts.map((a) =>
        account(`codex:${a.id}`, a.label, 'codex', a.active && codexRun, a.windows, a.budget, now, samples[`codex:${a.id}`] ?? []),
      )
    : [account('codex', 'Codex', 'codex', codexRun, input.codexWindows, input.codex, now, samples.codex ?? [])]
  return [...claude, ...codex].filter((a) => a.headroom !== null || a.engine === 'claude' || a.active)
}

/** Whether any account has numbers at all (otherwise the pill stays hidden). */
export function hasQuotaData(list: readonly QuotaAccountView[]): boolean {
  return list.some((a) => a.headroom !== null)
}

/** Most headroom first; accounts without numbers last; ties keep the run's
 * account first, then the Host's order. */
export function sortByHeadroom(list: readonly QuotaAccountView[]): QuotaAccountView[] {
  return list
    .map((a, i) => ({ a, i }))
    .sort((x, y) => {
      const hx = x.a.headroom ?? -1
      const hy = y.a.headroom ?? -1
      if (hx !== hy) return hy - hx
      if (x.a.active !== y.a.active) return x.a.active ? -1 : 1
      return x.i - y.i
    })
    .map((x) => x.a)
}

/** The account with the most headroom left, when there is any choice to make. */
export function mostHeadroom(list: readonly QuotaAccountView[]): QuotaAccountView | null {
  const withData = list.filter((a) => a.headroom !== null)
  if (withData.length < 2) return null
  return sortByHeadroom(withData)[0] ?? null
}

export interface QuotaPillBar {
  key: string
  /** 0–100: the bar's height share. */
  fill: number
  tone: QuotaTone
}

export interface QuotaPillModel {
  /** One bar per account with numbers: its 5-hour window (else the week). */
  bars: QuotaPillBar[]
  /** The account in use (else the first with numbers): its fuller window. */
  percent: number | null
  percentTone: QuotaTone
  /** The worst tone of any account. */
  border: QuotaTone
  /** Label of the account the % belongs to. */
  label: string | null
}

export function quotaPill(list: readonly QuotaAccountView[]): QuotaPillModel {
  const withData = list.filter((a) => a.headroom !== null)
  const bars = withData.map((a) => {
    const w = a.five ?? a.week
    return { key: a.key, fill: w?.fill ?? 0, tone: w?.tone ?? 'none' }
  })
  const main = withData.find((a) => a.active) ?? withData[0] ?? null
  return {
    bars,
    percent: main && main.headroom !== null ? 100 - main.headroom : null,
    percentTone: main?.tone ?? 'none',
    border: worstTone(withData.map((a) => a.tone)),
    label: main?.label ?? null,
  }
}

/** One account on the session status line (P2): its 2-letter tag and 5-hour %. */
export interface QuotaStripItem {
  key: string
  abbr: string
  label: string
  /** The 5-hour window's % (else the week's), as reported. */
  percent: number
  tone: QuotaTone
  active: boolean
}

/**
 * Two letters for an account: the first letters of its first two words
 * ("work-acme" → WA), else its first two letters ("personal" → PE); an email
 * counts its name part only. Codex is CX.
 */
export function accountAbbr(label: string, engine: 'claude' | 'codex' = 'claude'): string {
  if (engine === 'codex') return 'CX'
  const name = label.trim().split('@')[0] ?? ''
  const words = name.split(/[^\p{L}\p{N}]+/u).filter(Boolean)
  const abbr = words.length >= 2 ? `${[...words[0]][0]}${[...words[1]][0]}` : [...(words[0] ?? '')].slice(0, 2).join('')
  return (abbr || '?').toUpperCase()
}

/** Every account with numbers, the one in use first, then the Host's order. */
export function quotaStrip(list: readonly QuotaAccountView[]): QuotaStripItem[] {
  const items: QuotaStripItem[] = []
  for (const a of list) {
    const w = a.five ?? a.week
    if (!w) continue
    items.push({ key: a.key, abbr: accountAbbr(a.label, a.engine), label: a.label, percent: w.percent, tone: w.tone, active: a.active })
  }
  return [...items.filter((i) => i.active), ...items.filter((i) => !i.active)]
}

/** A countdown as its two largest units: `{ d, h }`, `{ h, m }` or `{ m }`
 * (at least 1 minute); null once due or unknown. */
export function countdownParts(
  target: number | null,
  now: number,
): { d: number; h: number } | { h: number; m: number } | { m: number } | null {
  if (target === null) return null
  const ms = target - now
  if (!(ms > 0)) return null
  const mins = Math.max(1, Math.ceil(ms / 60_000))
  const d = Math.floor(mins / 1440)
  const h = Math.floor((mins % 1440) / 60)
  const m = mins % 60
  if (d > 0) return { d, h }
  if (h > 0) return { h, m }
  return { m }
}

/** How long ago `at` was, in one unit: `now` (< 1 min), minutes, hours or days. */
export function ageParts(at: number | null, now: number): { unit: 'now' | 'm' | 'h' | 'd'; n: number } | null {
  if (at === null) return null
  const mins = Math.floor(Math.max(0, now - at) / 60_000)
  if (mins < 1) return { unit: 'now', n: 0 }
  if (mins < 60) return { unit: 'm', n: mins }
  if (mins < 1440) return { unit: 'h', n: Math.floor(mins / 60) }
  return { unit: 'd', n: Math.floor(mins / 1440) }
}

/** Remember each account's 5-hour reading for the pace forecast. */
export function noteQuotaSamples(
  prev: Readonly<Record<string, readonly QuotaSample[]>>,
  list: readonly QuotaAccountView[],
  now: number,
): Record<string, QuotaSample[]> {
  const next: Record<string, QuotaSample[]> = {}
  for (const a of list) {
    const before = prev[a.key] ?? []
    next[a.key] = a.five && !a.five.rolledOver ? pushQuotaSample(before, { at: now, pct: a.five.percent }) : [...before]
  }
  return next
}

/**
 * Where a quota Refresh stands. `sent`: waiting for the Host's ack, which it
 * sends right after its first (stored-snapshot) frame, so frames before it —
 * a post-turn push, say — say nothing about this request. `probing`: that
 * first frame said the Host is probing; the next frame that no longer says so
 * carries the fresh numbers.
 */
export type QuotaRefreshPhase = 'idle' | 'sent' | 'probing'

export type QuotaRefreshEvent =
  /** The ack; `refreshing` is what the latest frame (the reply's) said. */
  | { kind: 'ack'; ok: boolean; refreshing: boolean }
  | { kind: 'frame'; refreshing: boolean }

export function quotaRefreshStep(phase: QuotaRefreshPhase, ev: QuotaRefreshEvent): QuotaRefreshPhase {
  if (phase === 'sent' && ev.kind === 'ack') return ev.ok && ev.refreshing ? 'probing' : 'idle'
  if (phase === 'probing' && ev.kind === 'frame' && !ev.refreshing) return 'idle'
  return phase
}

/** A finger travelling at least this far sideways is a swipe, not a tap. */
export const SWIPE_SLOP_PX = 10
/** The strip scrolling at least this far (iOS reports sub-pixel offsets) is a swipe. */
export const SWIPE_SCROLL_PX = 4

/**
 * Whether a click on the quota strip ended a sideways swipe (the finger moved
 * `dx` px, the strip scrolled `dScroll` px since the pointer went down): then
 * it scrolled the strip and must not open the quota sheet.
 */
export function endedSwipe(dx: number, dScroll: number): boolean {
  return Math.abs(dx) >= SWIPE_SLOP_PX || Math.abs(dScroll) >= SWIPE_SCROLL_PX
}
