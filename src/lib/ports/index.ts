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

// ── T6: Delivery Radar ───────────────────────────────────────────────────────

import type { RadarSnapshotWire } from '@/controller/protocol'
import type { DoneRules, RadarThresholds } from '@/lib/deliveryRadar'

export type { RadarSnapshotWire }

/** T6: Delivery Radar. */
export interface RadarSource {
  /** Snapshots received from the most recent `radar_list` ack. */
  snapshots: PortValue<readonly RadarSnapshotWire[]>
  /** Map of project id → project name from the host's project list. */
  projectNames: PortValue<Record<string, string>>
  /** Desktop done-rules advertised by the host (stage/tester/hidden). */
  doneRules: PortValue<DoneRules>
  /** Desktop classification thresholds advertised by the host. */
  thresholds: PortValue<RadarThresholds>
  /** Timestamp (ms) of the oldest snapshot in `snapshots`; null when none. */
  updatedAt: PortValue<number | null>
  loading: PortValue<boolean>
  /** Refresh all (or specific) projects; `projectIds = []` means all. */
  refresh(projectIds?: string[]): void
}

// ── T6: Background processes ─────────────────────────────────────────────────

import type { RemoteProcEntry } from '@/lib/remoteProcs'

export type { RemoteProcEntry }

/** Add-todo request forwarded by the RadarPane. */
export interface TodoAddRequest {
  text: string
  projectId?: string | null
  dueDate?: string | null
  sourceUrl?: string | null
}

/** T6: Background processes. */
export interface ProcessesSource {
  entries: PortValue<readonly RemoteProcEntry[]>
  cpuHistory: PortValue<readonly number[]>
  rssHistory: PortValue<readonly number[]>
  /**
   * Total installed RAM reported by the Host in KiB; 0 when not yet received.
   * Populated from the `sys_mem_total` field of the `process_list` frame
   * (absent from older Hosts).
   */
  totalMemKb: PortValue<number>
  /** The Host's logical CPU core count (`sys_cpu_count`); 0 when unknown. */
  cpuCount: PortValue<number>
  loading: PortValue<boolean>
  error: PortValue<string | null>
  refresh(): void
  /** Stop an entry gracefully (force=false) or immediately (force=true). */
  killEntry(id: string, force: boolean): Promise<void>
  /** Kill a specific pid inside a tracked entry. */
  killPid(pid: number): Promise<void>
  /** Stop a batch of leftover/orphan entries (cleanup). */
  cleanupLeftovers(ids: string[]): Promise<void>
}
