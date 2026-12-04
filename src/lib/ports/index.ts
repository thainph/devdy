// Typed per-screen data ports (remote-desktop plan §1.2b).
//
// A screen shared by the desktop app and the Remote Control web client is a
// thin container per app over shared, presentational leaves. The container
// reads and acts through a port: the desktop backs it with its Pinia stores
// (`src/lib/ports/tauri/*`), the web client with the controller stores
// (`src/controller/desktop/sources/*`). Ports are typed per screen on purpose —
// there is no generic "command" passthrough, so nothing reaches the relay that
// the Host's allow-list does not already name.
//
// This file holds the shared vocabulary and the first two shapes (run,
// dashboard). Each track adds its own file next to it (`run.ts`,
// `dashboard.ts`, `inbox.ts`, …) and fills in the placeholder it owns below.
//
// Rule (ESLint-enforced): no store, `@tauri-apps/*`, `@/lib/tauri`, router or
// `*Window.ts`, composable or component imports here — types only, from
// pure `src/lib` modules (shared view types: `@/lib/viewTypes`).
import type { Ref } from 'vue'
import type { StreamEntry } from '@/lib/streamEvents'
import type { RtSession } from '@/lib/runtimeDashboard'
import type { RuntimeToday } from '@/lib/runtimeSnapshot'
import type { PermissionRequest, QuotaView, ResourcesView } from '@/lib/viewTypes'

/** A reactive value a port exposes; containers never write it. */
export type PortValue<T> = Readonly<Ref<T>>

/** How a permission prompt is answered (the Remote Control wire decisions). */
export type PermissionDecision = 'allow_once' | 'deny_once' | 'allow_always' | 'deny_always'

/** AskUserQuestion answers: `{ question text: selected answer }`. */
export type PermissionAnswers = Record<string, string>

/** One message from the composer. */
export interface RunTurn {
  text: string
  /** `@`-mentioned project file paths. */
  mentions: string[]
}

/** What a session screen (RunView / the web RunPane) reads and does. T2 fills in
 * the rest (context, rate limit, history paging, linked items) in `run.ts`. */
export interface RunDataSource {
  runId: PortValue<string | null>
  /** The transcript, as `StreamLog` renders it. */
  entries: PortValue<readonly StreamEntry[]>
  /** The run's status (`running`, `done`, `failed`, …); null while unknown. */
  status: PortValue<string | null>
  /** Open prompts for this run, oldest first. */
  permissionQueue: PortValue<readonly PermissionRequest[]>
  /** The history replay has not finished yet. */
  historyLoading: PortValue<boolean>
  /** Send a turn; resolves to whether the Host / CLI accepted it. */
  send(turn: RunTurn): Promise<boolean>
  cancel(): void
  respond(req: PermissionRequest, decision: PermissionDecision, answers?: PermissionAnswers): void
}

/** What the Dashboard reads and does. T3 fills in history and actions in `dashboard.ts`. */
export interface DashboardSource {
  /** Every live session (flat; the view builds the conductor/worker tree). */
  sessions: PortValue<readonly RtSession[]>
  quotas: PortValue<readonly QuotaView[]>
  resources: PortValue<ResourcesView | null>
  today: PortValue<RuntimeToday | null>
  /** Open a session (in its project tab). */
  openSession(runId: string, projectId?: string): void
}

// ── Placeholders: each owning track fills these in, in its own file ──────────

/** T4: PR inbox / GitHub mentions over items of type `T`. */
export interface InboxSource<T> {
  /** null until the first list arrives. */
  items: PortValue<readonly T[] | null>
  refresh(): void
}

/** T5: Slack threads, Todo, Notes list/detail over items of type `Item`. */
export interface ListDetailSource<Item> {
  items: PortValue<readonly Item[] | null>
  refresh(): void
}

/** T6: Delivery Radar. */
export interface RadarSource {
  refresh(): void
}

/** T6: Background processes. */
export interface ProcessesSource {
  refresh(): void
}
