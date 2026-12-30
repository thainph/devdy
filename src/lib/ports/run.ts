// The session screen's port (remote-desktop plan §1.2b, T2): what a container
// over the shared run leaves (src/components/run/*) reads and does beyond the
// RunDataSource basics.
//
// The web RunPane runs on it (src/controller/desktop/sources/run.ts, over the
// controller run store). The desktop RunView keeps its own Pinia / Tauri wiring
// in the view itself and feeds the same leaves through props — a full desktop
// adapter would re-route the app's busiest screen for no user-visible gain.
//
// Types only (ESLint-enforced, see ./index.ts).
import type { RateLimitWindows } from '@/stores/liveRuns'
import type { PermissionRequest } from '@/lib/viewTypes'
import type { PermissionDecision, PermissionAnswers, PortValue, RunDataSource, RunTurn } from './index'

export type { PermissionDecision, PermissionAnswers, RunDataSource, RunTurn }

/** A file or image attached to a turn (embedded; the Host gets the bytes). */
export interface RunAttachment {
  name: string
  mime: string
  data_base64: string
}

/** A turn with its attachments. */
export interface RunTurnInput extends RunTurn {
  attachments: RunAttachment[]
  /** The user chose to go on past the over-budget warning. */
  overrideBudget?: boolean
}

/** The run's engine / model / permission mode / Claude account ('' = the
 * Host's default for each). */
export interface RunSelection {
  engine: string
  model: string
  permissionMode: string
  claudeAccountId: string
}

/** A liveness notice of a running run (watchdog). */
export interface RunAttentionView {
  key: string
  kind: string
  message: string
  params: { mins?: number; secs?: number; tool?: string }
}

/** A Claude account a run may be switched to. */
export interface RunAccountChoice {
  id: string
  label: string
  email?: string | null
  isDefault: boolean
}

export interface RunSource extends RunDataSource {
  /** The project the screen is in (a new session starts there). */
  projectId: PortValue<string | null>
  /** The session's title, null while unknown. */
  title: PortValue<string | null>
  running: PortValue<boolean>
  /** A turn is on its way (its ack not back yet). */
  sending: PortValue<boolean>
  /** Older log lines exist above the loaded window. */
  hasOlder: PortValue<boolean>
  loadingOlder: PortValue<boolean>
  loadOlder(): void
  /** Context-window occupancy (tokens) and the model it is measured against. */
  contextTokens: PortValue<number>
  contextModel: PortValue<string | null>
  rateLimit: PortValue<RateLimitWindows | null>
  attention: PortValue<readonly RunAttentionView[]>
  /** `/` palette entries. */
  slashCommands: PortValue<readonly string[]>
  /** Project file paths (`@` palette, file links). */
  projectFiles: PortValue<readonly string[]>
  /** All directories including empty ones (from `project_file_list.dirs`);
   * empty array when the Host did not send this field. */
  projectDirs: PortValue<string[]>
  /** git status per path when host has `file_git_status`; empty otherwise. */
  fileStatuses: PortValue<Record<string, string>>
  /** Ask for the project files again (the `@` palette opened). */
  requestFiles(): void
  selection: PortValue<RunSelection>
  /** Change the run's selection (pushed to the Host for an existing run). */
  select(patch: Partial<RunSelection>): void
  /** Model pinned for this run; null = no pin (settings-driven hosts only). */
  modelPin?: PortValue<string | null>
  /** Pin (or unpin) a model for this run (settings-driven hosts only). */
  selectModelPin?(model: string | null): void
  /** Set the engine for this run before its first message (host feature
   * `pre_start_engine`); null resets to the Settings default. */
  selectEngine?(engine: string | null): void
  /** Default engine from Host Settings (the "isCustom" baseline). Absent when
   * the Host did not send it; fall back to 'claude' in that case. */
  defaultEngine?: PortValue<string | null>
  /** Default model from Host Settings for this run's engine (the Default chip
   * label). Absent when the Host did not send it; fall back to the live model. */
  defaultModel?: PortValue<string | null>
  /** Tools this run allows without prompting (from `run_meta.allowed_tools`).
   * Null when the Host has not reported any; absent means the port does not
   * support it and the caller should hide the allowed-tools badge. */
  allowedTools?: PortValue<string[] | null>
  accountChoices: PortValue<readonly RunAccountChoice[]>
  /** "Always" may be offered for this prompt. */
  allowAlways(req: PermissionRequest): boolean
  /** Send a turn with attachments (a new session when there is no run yet). */
  sendTurn(turn: RunTurnInput): Promise<boolean>
  /** Start `runId`'s process ahead of the send while its follow-up is typed,
   * with the selection's permission mode (see `composerPrewarm.ts`); absent,
   * or a no-op, where the backend can't. */
  prewarm?(runId: string): void
  /** Let go of `runId`'s prewarmed process (draft cleared, run left). */
  releasePrewarm?(runId: string): void
}

// Re-exported for containers that answer prompts through the port.
export type { PermissionRequest }
