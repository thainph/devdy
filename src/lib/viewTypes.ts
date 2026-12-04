// View types shared by the desktop app and the Remote Control web client:
// the props of shared leaves and the shapes the typed ports (src/lib/ports)
// expose. Types only — no Vue, store, composable, component or Tauri imports —
// so any shared file may use them.
import type { QuotaForecast } from './runtimeDashboard'
import type { RuntimeResources } from './runtimeSnapshot'

/** One permission prompt as the shared PermissionPrompt renders it. */
export interface PermissionRequest {
  run_id: string
  request_id: string
  tool_name: string
  tool_input: unknown
  session_id?: string | null
  cwd?: string | null
  /** Bridge-rendered prompt sentence (e.g. "Claude wants to edit foo.ts"). */
  title?: string | null
  /** Bridge-rendered subtitle describing the effect. */
  description?: string | null
  /** Short noun phrase for the action (e.g. "Edit file"). */
  display_name?: string | null
  /** A broker prompt (gh / ssh / aws …): answered once, never Always. */
  once_only?: boolean
}

/** One quota row of the Dashboard (StatQuota). */
export interface QuotaView {
  /** `codex`, `claude`, or `claude:<account id>` when several Claude accounts are set up. */
  key: string
  engine: 'claude' | 'codex'
  /** The Claude account's name when several are set up, else null. */
  label: string | null
  /** That account is the default one. */
  isDefault: boolean
  /** 0-100, null = no data yet. */
  pct: number | null
  resetsAt: number | null
  forecast: QuotaForecast
  /** The binding weekly window: 0-100, null = no data. */
  weekPct: number | null
  weekResetsAt: number | null
}

/** The Dashboard's resources card (StatResources). */
export interface ResourcesView extends RuntimeResources {
  /** CPU as a share of the whole machine (0-100). */
  cpuShare: number
  /** `cpuHistory` as shares of the whole machine (0-100), oldest first. */
  cpuShareHistory: number[]
  /** RAM samples (KB) kept by this window, oldest first. */
  ramHistory: number[]
  /** True when built from the background-processes snapshot. */
  fallback: boolean
}
