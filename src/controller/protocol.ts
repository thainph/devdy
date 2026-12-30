/**
 * Devdy Remote Control — Controller wire protocol (SRS §5).
 *
 * Byte-for-byte mirror of the relay's `relay/src/protocol.rs` and the Host's
 * `src-tauri/src/remote/protocol.rs`. The Controller is a relay *client*: it
 * sends `join` + a `control` handshake answer + `cmd` data frames, and receives
 * `room_ready`, `peer_left`, `error`, `control` (handshake offer) and `stream`
 * data frames.
 *
 * This module is PURE and Tauri-free (it must run in a plain browser). It only
 * knows the wire shapes; the crypto lives in `@/remote/e2e` and the transport
 * in `./connection`.
 */

import type { FetchedModel } from '@/lib/engineOptions'
import type { AiSuggestion, EstimateSource, FocusSettings, TodoPriority, TodoStatus } from '@/lib/focus'
import { parseFocusSettings } from '../lib/remoteFocus.ts'
import { parseProjectLinks, type ProjectLinksWire } from '../lib/remoteDesktop/projectLinks.ts'
import type { HistoryRun } from '../lib/runHistory.ts'
import {
  parseInterruptedRunWire,
  parseResumeResult,
  type InterruptedRunWire,
  type ResumeResult,
} from '../lib/interruptedRuns.ts'
import { providerOf, type ThreadProvider } from '../lib/providerOf.ts'
import {
  parseDeviceSyncFrame,
  type DeviceSyncDevicesFrame,
  type DeviceSyncProgressFrame,
  type DeviceSyncResultFrame,
} from '../lib/deviceSyncRemote.ts'
import type { SlackAccount } from '../lib/slackAccounts.ts'
import {
  parseProjectDetected,
  parseProjectSettings,
  type ProjectAdminPatchWire,
  type ProjectDetectedKind,
  type ProjectSettingsKind,
} from '../lib/remoteDesktop/projectAdmin.ts'
import {
  parseLibrary,
  parseLibraryExport,
  parseLibraryGroupMembers,
  parseLibraryItem,
  parseLibraryOutcome,
  parseSkillFile,
  type LibraryExportKind,
  type LibraryGroupMembersKind,
  type LibraryItemKind,
  type LibraryKindFrame,
  type LibraryOutcomeKind,
  type SkillFileKind,
} from '../lib/remoteDesktop/library.ts'
import {
  parseMcpServers,
  parseMcpTestResult,
  type McpCmdWire,
  type McpServersKind,
  type McpTestResultKind,
} from '../lib/remoteDesktop/mcp.ts'

/** Re-exported so controller modules import wire types from one place. */
export type { FetchedModel }

// ---- Frame types (snake_case wire strings, identical to the Rust side) ----

/**
 * The envelope `t` discriminator (SRS §5.1/§5.3). Only `join`, `handshake_done`,
 * `control`, `cmd`, `room_ready`, `peer_left`, `error` and `stream` are ever
 * seen by the Controller, but the full set is declared to round-trip cleanly.
 */
export type FrameType =
  | 'register_host'
  | 'join'
  | 'room_ready'
  | 'peer_left'
  | 'revoke'
  | 'error'
  | 'create_pair'
  | 'handshake_done'
  | 'resume'
  | 'keepalive'
  | 'stream'
  | 'permission_request'
  | 'cmd'
  | 'control'

/** The outermost relay envelope (SRS §5.1). `cipher` is opaque to the relay. */
export interface Envelope {
  t: FrameType
  /** Routing key. Empty for the pre-room `join` frame. */
  room_id?: string
  /** Monotonic sequence for loss/duplication detection (advisory). */
  seq?: number
  /** Opaque E2E payload (base64). Sealed for data frames; base64(JSON) for the
   * `control` handshake frames (public keys are not secret). */
  cipher?: string
  // ---- control-frame-only fields ----
  /** `join`: the one-time pairing code. */
  pair_code?: string
  /** `error`: machine-readable code. */
  code?: string
  /** `error`: human-readable message (never carries secrets). */
  message?: string
}

/** Build a `join { pair_code }` control frame (FR-003). The relay routes it to
 * the Host listening on that code; a newer join replaces an older one. */
export function joinFrame(pairCode: string): Envelope {
  return { t: 'join', pair_code: pairCode }
}

/**
 * Build a `control` data frame carrying a base64(JSON) handshake payload.
 * Public keys are not secret, so the handshake rides plaintext-base64 (spec §3
 * / Host `agent.rs`). The relay still cannot forge the session key without the
 * out-of-band `psk`.
 */
export function controlFrame(roomId: string, base64Json: string, seq: number): Envelope {
  return { t: 'control', room_id: roomId, cipher: base64Json, seq }
}

/** Build a sealed `cmd` data frame routed by `room_id` (Controller → Host). */
export function cmdFrame(roomId: string, sealedCipher: string, seq: number): Envelope {
  return { t: 'cmd', room_id: roomId, cipher: sealedCipher, seq }
}

/**
 * Build a `keepalive { room_id }` heartbeat. A browser cannot originate WS ping
 * frames, so once a run stops streaming the socket would be reaped by idle
 * proxies; this app-level beat keeps it warm and feeds our own liveness
 * watchdog. Carries no cipher — the relay just echoes it back.
 */
export function keepaliveFrame(roomId: string): Envelope {
  return { t: 'keepalive', room_id: roomId }
}

// ---- Handshake payloads (spec §3, base64(JSON) in the `control` cipher) ----

/** Host → Controller: the Host's ephemeral public key + its fingerprint. */
export interface HsOffer {
  kind: 'hs_offer'
  /** Host ephemeral X25519 public key, lowercase hex (32B → 64 chars). */
  host_pub: string
  /** BLAKE2b fingerprint of `host_pub`, lowercase hex. Checked against the QR. */
  host_fingerprint: string
}

/** Controller → Host: the Controller's ephemeral public key. */
export interface HsAnswer {
  kind: 'hs_answer'
  /** Controller ephemeral X25519 public key, lowercase hex. */
  controller_pub: string
}

export type HandshakePayload = HsOffer | HsAnswer

/**
 * Parse a decoded handshake JSON into a typed {@link HsOffer}, or `null` if it
 * is not a well-formed offer. We only ever *receive* offers; we *send* answers.
 */
export function parseHsOffer(json: unknown): HsOffer | null {
  if (!json || typeof json !== 'object') return null
  const o = json as Record<string, unknown>
  if (o.kind !== 'hs_offer') return null
  if (typeof o.host_pub !== 'string' || typeof o.host_fingerprint !== 'string') return null
  if (!isHex(o.host_pub) || o.host_pub.length !== 64) return null
  if (!isHex(o.host_fingerprint) || o.host_fingerprint.length !== 64) return null
  return { kind: 'hs_offer', host_pub: o.host_pub, host_fingerprint: o.host_fingerprint }
}

/** Whether a decoded handshake JSON is the Host's `hs_reject`: our first sealed
 * frame opened with none of its secrets (wrong OTP, or a session token that the
 * owner rotated away by signing us out). */
export function isHsReject(json: unknown): boolean {
  return !!json && typeof json === 'object' && (json as Record<string, unknown>).kind === 'hs_reject'
}

/** Build the `hs_answer` JSON string to base64-encode into a control frame. */
export function hsAnswerJson(controllerPubHex: string): string {
  const answer: HsAnswer = { kind: 'hs_answer', controller_pub: controllerPubHex }
  return JSON.stringify(answer)
}

// ---- Decrypted business payloads (SRS §5.2, `#[serde(tag = "kind")]`) ----
//
// Grouped in `region:` banners, one per domain. The remote-desktop tracks add
// wire types only inside their own region (owner in brackets) so parallel
// branches touch different line ranges.

// ══ region: core: runs, transcript, permissions, composer, quota ════════════

/** A raw stream-json SDK event (`run:event`). */
export interface StreamKind {
  kind: 'stream'
  run_id: string
  event: unknown
}
/** A console/output line (`run:output`). */
export interface OutputKind {
  kind: 'output'
  run_id: string
  line: string
  is_stderr?: boolean
}
/** One console line inside an {@link OutputBatchKind}. */
export interface OutputLine {
  line: string
  is_stderr?: boolean
}
/**
 * Several consecutive output lines of one run, coalesced into a single frame to
 * cut per-line WebSocket + AEAD overhead on a mobile link. The Host only sends
 * these once we advertise {@link FEATURE_OUTPUT_BATCH}; lines arrive in emission
 * order and must be applied in order.
 */
export interface OutputBatchKind {
  kind: 'output_batch'
  run_id: string
  lines: OutputLine[]
}
/** A tool permission request forwarded to the Controller (FR-006/BR-007). */
export interface PermissionRequestKind {
  kind: 'permission_request'
  run_id: string
  request_id: string
  tool: string
  input: unknown
  cwd?: string | null
  /** A broker prompt (gh / glab / ssh / aws / az / terraform): answer once
   * only — the Host refuses Always for it. */
  once_only?: boolean
  /** The prompt is a conductor worker's: its conductor's run id (host feature
   * `conductor_workers`; workers are not in the run list). */
  conductor_run_id?: string | null
}
/** The run finished (`run:done`). */
export interface DoneKind {
  kind: 'done'
  run_id: string
  status: string
}
/** A batch of replayed history lines (FR-005); `done` marks the last batch. */
export interface HistoryKind {
  kind: 'history'
  run_id: string
  lines: string[]
  done: boolean
}
/** One page of a run log (host feature `history_paging`), batched like
 * `history`: every frame repeats the cursors, `done` marks the last. Cursors
 * are byte offsets into the run log, always on a record boundary. */
export interface HistoryPageKind {
  kind: 'history_page'
  run_id: string
  lines: string[]
  done: boolean
  /** What the page answers; a `reset` page is always a `tail`. `from`: a
   * forward page (host feature `prompt_index`). */
  mode: 'tail' | 'before' | 'after' | 'from'
  /** Where the first line starts (send as `before` for older lines). */
  start: number
  /** Just past the last line (send as `after` for newer lines). */
  end: number
  has_older: boolean
  /** A `from` page stopped before the log's end: more lies after `end`. */
  has_newer: boolean
  /** Fingerprint of the log's first record. */
  log_id: string
  /** The cursor sent no longer fits the log: this tail replaces the run. */
  reset: boolean
  /** The run's `system.init` record, when a tail starts past it. */
  preamble: string | null
}
/** An advisory the Host sends (e.g. "already handled"). */
export interface NoticeKind {
  kind: 'notice'
  run_id?: string | null
  text: string
}
/** Host acknowledgement for a controller command that must not be echoed
 * optimistically before the Host has actually accepted it. */
export interface CommandAckKind {
  kind: 'command_ack'
  command_id: string
  action: string
  accepted: boolean
  reason?: string | null
  /** `start_run` that created a new session: the new run's id. */
  run_id?: string | null
  /** `todo_add` / `note_add`: the new item's id. */
  item_id?: string | null
  /** How many things it changed: `cleanup_leftovers` (entries stopped),
   * `runs_clear_all` (runs deleted) — host feature `run_menu`. */
  count?: number | null
}
/** Correlated permission resolution. A stale acknowledgement must never clear a
 * newer permission request. */
export interface PermissionResolvedKind {
  kind: 'permission_resolved'
  run_id: string
  request_id: string
  accepted: boolean
  reason?: string | null
  /** Always answers only: whether the desktop could keep the standing choice
   * (false = it applied this once). */
  remembered?: boolean | null
}
/**
 * The Host granted a session token after a successful OTP (or reconnect). The
 * Controller persists it (see `sessionTokenStore`) to re-attach without an OTP
 * within the sliding idle window. Receiving this is the sole signal that auth
 * SUCCEEDED.
 */
export interface SessionTokenKind {
  kind: 'session_token'
  /** Opaque reconnect secret (the `session_secret`, hex). Never logged. */
  token: string
  run_id: string
  rendezvous_code: string
  /** Absolute idle expiry as Unix seconds (advisory; the store slides its own). */
  idle_expires_at: number
  /** What the Host supports ({@link HostFeature}); empty from an older Host. */
  host_features: string[]
  /** The desktop's UI language (`en` / `vi`); null from an older Host. */
  host_locale: string | null
  /** The Host app's version; absent from an older Host. */
  host_version?: string
}
/**
 * The outcome of an auth attempt. `ok:false` means the OTP was wrong / expired /
 * attempts exhausted; the UI re-prompts. `ok:true` is redundant with
 * {@link SessionTokenKind} but kept for completeness.
 */
export interface AuthResultKind {
  kind: 'auth_result'
  ok: boolean
  run_id: string
  reason?: string | null
}
/** One slash command the Host advertises for the bound run's engine. */
export interface SlashCommand {
  name: string
  description?: string | null
}
/** The slash commands available for the bound run (composer palette). */
export interface SlashCommandListKind {
  kind: 'slash_command_list'
  commands: SlashCommand[]
}
/** One saved prompt (Settings → Prompt Templates on the Host). */
export interface SavedPromptInfo {
  id: string
  title: string
  body: string
}
/** The user's saved prompt library (composer "insert saved prompt" picker). */
export interface SavedPromptListKind {
  kind: 'saved_prompt_list'
  prompts: SavedPromptInfo[]
}
/** An account entry in a {@link SettingsSnapshotKind} (labels / id / default
 * flag only — no tokens or secrets). */
export interface SettingsAccountInfo {
  id: string
  label: string
  detail?: string | null
  is_default: boolean
}

/** A Claude account entry in a {@link SettingsSnapshotKind}. */
export interface SettingsClaudeAccountInfo {
  id: string
  label: string
  is_default: boolean
  usage_pct?: number | null
}

/** A Codex account entry in a {@link SettingsSnapshotKind}. */
export interface SettingsCodexAccountInfo {
  id: string
  label: string
  is_default: boolean
  usage_pct?: number | null
  status: string
  email?: string | null
  plan?: string | null
}

/** A simple count summary in a {@link SettingsSnapshotKind}. */
export interface SettingsCountSummary {
  count: number
}

/** Inbox API state in a {@link SettingsSnapshotKind} (the desktop toggle;
 * the bearer token and port never leave the Host). */
export interface SettingsInboxSummary {
  enabled: boolean
}

/** Account lists + run-default settings for the web Settings screen
 * ({@link FEATURE_SETTINGS_MIRROR}). Labels / counts only — no tokens. */
export interface SettingsSnapshotKind {
  kind: 'settings_snapshot'
  github_accounts: SettingsAccountInfo[]
  gitlab_accounts: SettingsAccountInfo[]
  aws_accounts: SettingsAccountInfo[]
  azure_accounts: SettingsAccountInfo[]
  /** Empty from an older Host. */
  cloudflare_accounts: SettingsAccountInfo[]
  google_accounts: SettingsAccountInfo[]
  claude_accounts: SettingsClaudeAccountInfo[]
  claude_auto_balance: boolean
  codex_accounts: SettingsCodexAccountInfo[]
  codex_auto_balance: boolean
  default_engine: string
  claude_model: string
  codex_model: string
  inbox: SettingsInboxSummary
  slack_customers: SettingsCountSummary
  /** Connected Slack workspaces, no tokens (host feature `slack_accounts`); null = none, or an older Host. */
  slack_accounts: SlackAccount[] | null
}

/** Engine state pushed by the Host via `engines.status`
 * ({@link FEATURE_ENGINES_STATUS}). `path` is intentionally absent. */
export interface EngineStatusWire {
  engine: string
  requiredVersion: string
  installedVersion?: string | null
  state: 'checking' | 'ok' | 'missing' | 'outdated' | 'installing' | 'broken' | 'error'
  progress?: {
    engine: string
    version: string
    phase: 'downloading' | 'verifying' | 'extracting' | 'finalizing'
    downloadedBytes: number
    totalBytes?: number | null
  } | null
  error?: string | null
}

/** Per-engine disk usage in an `engines_status` frame. */
export interface EngineDiskWire {
  engine: string
  inUseBytes: number
  oldBytes: number
}

/** Engine states + disk usage from `engines.status`
 * ({@link FEATURE_ENGINES_STATUS}). */
export interface EnginesStatusKind {
  kind: 'engines_status'
  engines: EngineStatusWire[]
  disk: EngineDiskWire[]
}

/** The desktop settings this browser may edit ({@link FEATURE_APP_SETTINGS}),
 * key → stored value (run defaults, AI & translation, usage & budget). */
export interface AppSettingsKind {
  kind: 'app_settings'
  settings: Record<string, string>
}
/** A device that gets this Host's notifications (labels and times only). */
export interface PushDeviceWire {
  id: string
  label: string
  created_at: string
  last_ok_at?: string | null
}
/** The paired devices ({@link FEATURE_APP_SETTINGS}). */
export interface DevicesKind {
  kind: 'devices'
  devices: PushDeviceWire[]
}
/** One engine + its selectable models (composer footer selectors). */
export interface EngineModelOption {
  id: string
  label: string
  models: { id: string; label: string }[]
  default_model?: string | null
}
/** The engine/model options the Host offers (composer footer selectors). */
export interface EngineModelOptionsKind {
  kind: 'engine_model_options'
  /** LEGACY: the Host's copy of the curated alias table. We render our own
   * bundled copy instead, so this is parsed but unused. */
  engines: EngineModelOption[]
  /** Models the Host DISCOVERED from the account — the part we cannot know on
   * our own. Merged with the bundled curated table exactly as the desktop
   * composer merges them, so both selectors offer the same list. */
  claude_models: FetchedModel[]
  codex_models: FetchedModel[]
  /** Managed Claude accounts a run may be switched to (desktop parity). */
  claude_accounts: ClaudeAccountChoice[]
}

/** One managed Claude account offered in the run-settings menu. */
export interface ClaudeAccountChoice {
  id: string
  label: string
  is_default: boolean
  email?: string | null
}
/** Git working-tree status letter (host feature `file_git_status`). */
export type GitStatus = 'M' | 'A' | 'D' | 'R' | '?'

/** The project file list for the bound run (@mention autocomplete). */
export interface ProjectFileListKind {
  kind: 'project_file_list'
  run_id: string
  /** Flat list of project-relative paths. */
  files: string[]
  /** Every directory the Host's walk reached (empty ones too), project-
   * relative. Absent from an older Host (and when the project has none):
   * directories are then inferred from `files`. */
  dirs?: string[]
  /** Git working-tree status per path (`M`/`A`/`D`/`R`/`?`), the Host's
   * `file_git_status` map. Present only when the Host advertises
   * `file_git_status` and the project is in a git repo; absent paths are
   * unmodified. */
  file_git_status?: Record<string, GitStatus>
}
/** One file a `read_project_file` asked for (host feature `file_read`),
 * matched by `request_id`. Exactly one of `content` / `data_base64` / `error`
 * is set; a `binary` file carries none. `error` is a short code
 * (`blocked`, `outside`, `not_found`, `too_large`, …). */
export interface ProjectFileKind {
  kind: 'project_file'
  /** '' for a project-scoped read (`project_id` set instead). */
  run_id: string
  project_id?: string | null
  request_id: string
  path: string
  rel_path: string | null
  size: number
  file_kind: 'text' | 'image' | 'binary'
  content: string | null
  truncated: boolean
  mime: string | null
  data_base64: string | null
  error: string | null
}
/** The bound run's live engine/model/permission-mode selection (mirror of the
 * desktop composer). Pushed on pairing and on every change, either direction. */
export interface RunMetaKind {
  kind: 'run_meta'
  run_id: string
  engine?: string | null
  model?: string | null
  permission_mode?: string | null
  /** Which managed Claude account the run executes with. `''` is the global
   * `~/.claude`; `null` means the Host did not report it (so leave ours alone). */
  claude_account_id?: string | null
  /** Model pinned for this run; `''` = no pin (follow Settings). */
  model_pin?: string | null
  /** Default engine from Host Settings (the segmented control shows this as the
   * unpin baseline when deciding whether the run is "custom"). */
  default_engine?: string | null
  /** Default model from Host Settings for this run's engine (shown in the
   * Default chip label; the user picks a specific model against this). */
  default_model?: string | null
  /** Tools the run currently allows without prompting (the allowed-tools badge in
   * the docked permission prompt). Absent from older Hosts; sent as a partial
   * frame (only this field) when tool_perm_set fires. */
  allowed_tools?: string[] | null
}

/** One provider's subscription plan-usage verdict (mirror of the desktop
 * `stats::BudgetStatus`). `source === 'plan'` means a real /usage window was
 * captured; `'disabled'` means no plan data (render a quiet, empty row). */
export interface PlanBudget {
  source: string
  period: string
  percent: number
  is_warning: boolean
  is_over: boolean
  reset?: string | null
  captured_at?: string | null
  is_stale: boolean
  status?: string | null
  rolled_over?: boolean
}
/** One plan window (mirror of Host `stats::PlanWindowStatus`). */
export interface PlanWindowWire {
  percent: number
  is_warning: boolean
  is_over: boolean
  reset?: string | null
  captured_at?: string | null
  is_stale: boolean
  rolled_over?: boolean
}
/** Both windows of one snapshot (Host `stats::PlanWindowsStatus`); a window
 * with no data is absent. */
export interface PlanWindowsWire {
  five_hour?: PlanWindowWire | null
  week?: PlanWindowWire | null
  /** Subscription tier ('pro' | 'max' | …). */
  plan?: string | null
}
/** One managed Claude account's plan utilization — a desktop `BudgetBadge` row. */
export interface ClaudeAccountUsage {
  id: string
  label: string
  /** Whether the focused run actually executes with this account. */
  active: boolean
  budget?: PlanBudget | null
  /** Both windows; absent from an older Host. */
  windows?: PlanWindowsWire | null
}
/** Subscription plan-usage badges (Claude + Codex), mirror of the desktop
 * `BudgetBadge`. Pushed on pairing and after each turn finishes. */
export interface PlanUsageKind {
  kind: 'plan_usage'
  /** Usage for the focused run's account only. Superseded by `claude_accounts`
   * when the Host reports managed accounts; kept for older Hosts. */
  claude?: PlanBudget | null
  codex?: PlanBudget | null
  /** Label of the Claude account the focused run is using (which account the
   * utilization belongs to). Absent for a global/legacy run. */
  claude_account?: string | null
  /** Every managed Claude account with its own usage. Empty from an older Host,
   * or when no accounts are configured. */
  claude_accounts?: ClaudeAccountUsage[]
  /** Both windows of `claude` / `codex`; absent from an older Host. */
  claude_windows?: PlanWindowsWire | null
  codex_windows?: PlanWindowsWire | null
  /** The Host started a fresh probe: another frame follows when it is done. */
  refreshing?: boolean
}

/** Non-secret run metadata (mirror of Host `protocol.rs::RunInfo`). */
export interface RunInfo {
  id: string
  project_id: string
  project_name: string
  title?: string | null
  /** Run kind (`session` / `issue` / `pr`). */
  type: string
  ref_number?: number | null
  status: string
  engine: string
  /** Effective model the run was (or will be) spawned with (host feature
   * `settings_driven_runs`; older Host omits it). */
  model?: string | null
  /** Model pinned for this run; `''` / `null` = no pin (host feature
   * `settings_driven_runs`; older Host omits it). */
  model_pin?: string | null
  created_at: string
  updated_at?: string | null
  /** When the last turn ended (a multi-turn session finishes every turn). */
  finished_at?: string | null
  /** Pinned to the top of the desktop History (an older Host omits it). */
  pinned?: boolean
  /** Position inside the project's pinned group (manual order); omitted when
   * unpinned or by an older Host. */
  pin_order?: number
  /** When the user last saw the run's result, on any device or the desktop
   * (host feature `seen`; an older Host omits it). Finished after = unread. */
  seen_at?: string | null
  /** Conductor workers this run spawned / still running (omitted when 0 or
   * from an older Host). Workers themselves are not listed. */
  worker_count?: number
  workers_running?: number
  /** True if the desktop has protected this run (cannot be deleted). An older
   * Host omits it; treat absence as false. */
  protected?: boolean
  /** Branch of the worktree the run is bound to (omitted when not in a worktree
   * or from an older Host). */
  worktree_branch?: string | null
  /** Running right now by the Host's run registry (a live sidecar, or a
   * conductor with a live worker) — `status` alone can be a leftover
   * `running` or a never-started `fetched`. An older Host omits it; see
   * `isRunning` in `@/lib/remoteDashboard`. */
  live?: boolean
  /** The issue / PR page on GitHub / GitLab (host feature `run_menu`). */
  web_url?: string | null
  /** `conductor` (even before its first worker) / `worker`; absent for a
   * plain run or from an older Host (host feature `run_list_workers`). */
  role?: string | null
  /** The conductor that spawned this worker (only on `run_list.workers`). */
  conductor_run_id?: string | null
}

/** A snapshot of every run the Controller may browse/control (FR-004+). */
export interface RunListKind {
  kind: 'run_list'
  runs: RunInfo[]
  /** The conductor workers running now (host feature `run_list_workers`);
   * empty from an older Host. Workers are never in `runs`. */
  workers: RunInfo[]
}

/** One project the Controller can start a run in (mirror of Host `ProjectInfo`). */
export interface ProjectInfo {
  id: string
  name: string
  path: string
  /** The desktop's project-card footer (default accounts, mapped servers),
   * labels only. Sent only with the data screens; absent from an older Host. */
  links?: ProjectLinksWire
  /** Unresolved skill + rule sync conflicts (the sidebar's Projects badge);
   * host feature `project_admin`, absent when none. */
  conflicts?: number
}

/** The projects the Controller can create a new run in (Phase 2). */
export interface ProjectListKind {
  kind: 'project_list'
  projects: ProjectInfo[]
}

// ══ region: data: todos, notes, toggles, focus, appearance, push ════════════
// Data features ({@link FEATURE_DATA}).

/** One todo (mirror of Host `TodoInfo`). Of the Focus fields only what the
 * web Todos list needs for its lateness; an older Host sends none of them. */
export interface TodoInfo {
  id: string
  /** The full text: the first line is the title, the rest a note. */
  text: string
  done: boolean
  project_id?: string | null
  /** Local `YYYY-MM-DD`. */
  due_date?: string | null
  due_time?: string | null
  created_at: string
  completed_at?: string | null
  status?: TodoStatus | null
  priority?: TodoPriority | null
  estimate_min?: number | null
  /** RFC3339. */
  snoozed_until?: string | null
  /** RFC3339 with the Host's offset: deadline + time, or the end of its working day. */
  effective_due?: string | null
  /** Linked sessions whose run still exists. */
  linked_run_count?: number
}

/** Every todo; the Controller filters by project / done locally. */
export interface TodoListKind {
  kind: 'todo_list'
  todos: TodoInfo[]
}

/** The Focus settings, as stored (normalised) by the Host. */
export interface FocusSettingsKind {
  kind: 'focus_settings'
  settings: FocusSettings
}

/** The answer to a `focus_ai_suggest` (host feature `focus_ai`), matched by
 * `request_id`: the suggestion when `ok`, else a short `error` code. */
export interface FocusAiResultKind {
  kind: 'focus_ai_result'
  request_id: string
  ai_kind: string
  ok: boolean
  result: AiSuggestion | null
  error: string | null
}

/** The online devices a pull can come from (host feature `device_sync`). */
export type DeviceSyncDevicesKind = DeviceSyncDevicesFrame
/** Progress of a web-started analysis / apply, matched by `request_id`. */
export type DeviceSyncProgressKind = DeviceSyncProgressFrame
/** The end of a web-started analysis (`plan`) / apply (`report`), or a short `error` code. */
export type DeviceSyncResultKind = DeviceSyncResultFrame

/** One note (Markdown) — mirror of Host `NoteInfo`. */
export interface NoteInfo {
  id: string
  title: string
  content: string
  project_id?: string | null
  updated_at: string
  created_at?: string | null
  linked_run_count?: number
}

/** One note-list row: title + the start of the body (mirror of Host `NoteSummary`). */
export interface NoteSummary {
  id: string
  title: string
  /** The first few hundred characters of the Markdown body. */
  preview: string
  project_id?: string | null
  updated_at: string
  created_at?: string | null
  linked_run_count?: number
}

/** Notes matching a `note_list` / `note_search`, echoing the filter so a stale
 * reply can be dropped. Rows carry a preview only; see {@link NoteKind}. */
export interface NoteListKind {
  kind: 'note_list'
  notes: NoteSummary[]
  project_id: string | null
  query: string | null
}

/** One skill / rule / MCP server switch. Names + on/off only. */
export interface ToggleItem {
  id: string
  name: string
  enabled: boolean
}

/** The built-in `devdy` MCP server switch; `global` while it is app-wide. */
export interface BuiltinToggle {
  enabled: boolean
  global: boolean
}

/** What is switched on for one project. Names + on/off only — never server
 * config, hosts, logins, env / header values or tokens. */
export interface ProjectTogglesKind {
  kind: 'project_toggles'
  project_id: string
  mcp_servers: ToggleItem[]
  skills: ToggleItem[]
  rules: ToggleItem[]
  builtin_devdy: BuiltinToggle
  /** Absent from an older Host. */
  builtin_google?: BuiltinToggle
  servers: ToggleItem[]
  github_accounts: ToggleItem[]
  gitlab_accounts: ToggleItem[]
  aws_accounts: ToggleItem[]
  azure_accounts: ToggleItem[]
  /** Empty from an older Host. */
  cloudflare_accounts: ToggleItem[]
  /** The project's default account of each git / cloud kind: the row the Host
   * marks `is_default`. Kept off the rows themselves so the phone's switch
   * screens (which read `is_default` as the Claude app-wide default) are
   * unchanged. Absent from an older Host. */
  default_account_ids: DefaultAccountIds
}

/** See {@link ProjectTogglesKind.default_account_ids}. */
export type DefaultAccountIds = Partial<Record<'github' | 'gitlab' | 'aws' | 'azure' | 'cloudflare', string>>

/** The desktop's theme (`light` / `dark` / `system` / `schedule`) + named color
 *  palette. The rest is absent from an older Host (it only mirrors light / dark);
 *  values are validated by `parseAppearance` (lib/controllerAppearance.ts). */
export interface AppearanceKind {
  kind: 'appearance'
  theme: string
  color_theme: string
  tone?: unknown
  softness?: unknown
  contrast?: unknown
  schedule?: unknown
  reduce_transparency?: unknown
}

/** One full note (`note_get`). */
export interface NoteKind {
  kind: 'note'
  note: NoteInfo
}

/** Which event kinds push notifications cover (desktop or device switches). */
export interface PushEventsWire {
  pending: boolean
  done: boolean
  failed: boolean
  /** Focus reminders; absent from a Host without them. */
  focus?: boolean
  /** Quota alerts (warning / out / reset); absent from a Host without them. */
  quota?: boolean
}

/** Web Push setup (`push_config`): the VAPID key to subscribe with, whether
 * the endpoint asked about is subscribed, the desktop's switches and this
 * device's own (a kind is sent only when both have it on). */
export interface PushConfigKind {
  kind: 'push_config'
  vapid_public_key: string
  subscribed: boolean
  events: PushEventsWire
  /** This device's switches; null when not subscribed or from an older Host
   * (which cannot set them). */
  device_events: PushEventsWire | null
}

// ══ region: my prs (W4) ═════════════════════════════════════════════════════

import type { MyPrActivity, MyPrGroup, MyPrItem, MyPrReviewer, MyPrReviewState, MyPrThread } from '@/lib/myPrs'

/** Pushed on `my_prs_list` / `my_prs_refresh` and after every fetch. */
export interface MyPrsKind {
  kind: 'my_prs'
  items: MyPrItem[]
  fetched_at: string | null
  refreshing: boolean
  failed_accounts: string[]
  error: string | null
}

// ══ region: pr inbox (T4) ═══════════════════════════════════════════════════

/** One PR waiting for the user's review (the desktop PR Inbox). `key`
 * (`owner/repo#number`) is what `pr_review_*` send back. */
export interface PrInboxInfo {
  key: string
  owner: string
  repo: string
  number: number
  title: string
  html_url: string
  author_login: string
  author_avatar_url: string | null
  author_is_bot: boolean
  draft: boolean
  labels: string[]
  updated_at: string
  /** A Devdy project has the repo: the PR can be reviewed. */
  mapped: boolean
  project_id: string | null
  project_name: string | null
  /** The account asked to review (the one the review runs as). */
  account_label: string
  existing_run_id: string | null
  existing_run_status: string | null
  /** New commits landed after the review fetched the PR. */
  updated_since_review: boolean
  // ---- G12 fields (absent from older Hosts; all optional) ----
  review_decision?: string | null
  ci_state?: string | null
  additions?: number | null
  deletions?: number | null
  requested_reviewers?: Array<{ login_or_slug: string; kind: 'user' | 'team'; avatar_url: string | null }>
  /** Label only — account ids stay on the Host. */
  reviewer_accounts?: Array<{ account_label: string }>
  reviewed_elsewhere_by?: string | null
}

/** The PR inbox ({@link FEATURE_PR}): pushed on `pr_inbox_list` and after every fetch. */
export interface PrInboxKind {
  kind: 'pr_inbox'
  items: PrInboxInfo[]
  /** null before the Host's first fetch. */
  fetched_at: string | null
  /** A fetch is running; a fresh `pr_inbox` follows. */
  refreshing: boolean
  /** Accounts whose fetch failed (their PRs may be missing). */
  failed_accounts: string[]
  /** The last fetch failed (a short code). */
  error: string | null
  /** PRs already reviewed with another of the user's accounts, never in
   * `items` (host feature `pr_reviewed_elsewhere`; empty from older Hosts). */
  reviewed_elsewhere: PrInboxInfo[]
  /** The configured GitHub accounts, oldest first — label and whether it can
   * fetch, never an id or token (host feature `inbox_settings`; empty from
   * older Hosts). */
  accounts: GithubAccountInfo[]
  /** Background check interval in minutes, 0 = off; null from older Hosts. */
  poll_minutes: number | null
}

/** A configured GitHub account as the Controller sees it. */
export interface GithubAccountInfo {
  label: string
  /** A validated login and a stored token: it can fetch. */
  usable: boolean
}

/** Why one account's fetch failed (`auth` | `forbidden` | `rate_limited` |
 * `timeout` | `network` | `failed`). */
export interface AccountErrorInfo {
  account_label: string
  code: string
}

/** `review` / `rereview` (PR inbox) or `check` (mentions). */
export type InboxPromptName = 'review' | 'rereview' | 'check'

/** A configurable inbox prompt as its editor shows it (host feature
 * `inbox_settings`): pushed on `pr_prompt_get` / `mention_prompt_get` and
 * after a save. */
export interface InboxPromptKind {
  kind: 'inbox_prompt'
  prompt_kind: InboxPromptName
  saved_prompt_id: string | null
  prompt: string
}

// ══ region: runtime / processes (T3) ════════════════════════════════════════

/** One child process inside a [`RemoteProcEntry`] (redacted command line). */
export interface RemoteChildProc {
  pid: number
  ppid: number
  /** Redacted and truncated command line (≤ 200 chars). */
  command: string
  cpu: number
  rss_kb: number
  started_at?: string
  is_root: boolean
}

/** One background process entry as the Controller sees it ([`FEATURE_PROCESSES`]). */
export interface RemoteProcEntry {
  id: string
  label: string
  run_id?: string
  project_name?: string
  project_id?: string
  pid?: number
  uptime_secs: number
  /** `"active"` | `"leftover"` | `"orphan"` */
  state: string
  /** Serialised ProcKind (snake_case). */
  kind: string
  /** Aggregate CPU (% per core, summed across child processes). */
  cpu: number
  /** Aggregate RSS in KiB. */
  rss_kb: number
  created_at: string
  ended_at?: string
  processes: RemoteChildProc[]
}

/** Non-infra processes Devdy tracks. Pushed on `list_processes` and after `kill_process` / `kill_pid` / `cleanup_leftovers`. */
export interface ProcessListKind {
  kind: 'process_list'
  entries: RemoteProcEntry[]
  /** Aggregate CPU history (% summed), oldest first (~12 samples). */
  cpu_history: number[]
  /** Aggregate RSS history (KiB summed), oldest first (~12 samples). */
  rss_history: number[]
  /** Machine total RAM (KiB). 0 or absent from older Hosts (G8, additive). */
  sys_mem_total?: number
  /** Logical CPU core count. Absent from older Hosts (additive). */
  sys_cpu_count?: number
  /** Events per minute over the live runs, oldest first — the Dashboard's
   * activity chart (host feature `run_menu`; absent from an older Host). */
  activity?: number[]
  /** What each live run is doing now (the Dashboard's "now" line and its
   * running / quiet state); absent from an older Host. */
  run_now?: RunNowWire[]
  /** Each live run's CPU / RAM and context use (host feature `run_metrics`;
   * absent from an older Host). */
  run_metrics?: RunMetricsWire[]
}

/** One live run's gauges on `process_list.run_metrics`: numbers only. */
export interface RunMetricsWire {
  run_id: string
  /** CPU % summed over the run's process tree. */
  cpu: number
  /** Resident memory (bytes) summed over the run's process tree. */
  rss_bytes: number
  /** Tokens in the context window now (0 = just compacted); null when unknown. */
  context_used: number | null
  /** The run's context-window limit; null when unknown. */
  context_limit: number | null
}

function parseRunMetrics(v: unknown): RunMetricsWire[] {
  if (!Array.isArray(v)) return []
  const num = (x: unknown) => (typeof x === 'number' && Number.isFinite(x) ? x : null)
  return v.flatMap((e) => {
    if (!e || typeof e !== 'object') return []
    const o = e as Record<string, unknown>
    if (typeof o.run_id !== 'string') return []
    return [{
      run_id: o.run_id,
      cpu: num(o.cpu) ?? 0,
      rss_bytes: num(o.rss_bytes) ?? 0,
      context_used: num(o.context_used),
      context_limit: num(o.context_limit),
    }]
  })
}

/** A tool call in {@link RunNowWire} (summary sanitized by the Host). */
export interface RunNowToolWire {
  name: string
  summary: string
  started_at: string
}

/** One live run's current activity on `process_list.run_now`. */
export interface RunNowWire {
  run_id: string
  current_tool?: RunNowToolWire | null
  last_tool?: RunNowToolWire | null
  last_event_at?: string | null
}

function parseRunNowTool(v: unknown): RunNowToolWire | null {
  if (!v || typeof v !== 'object') return null
  const o = v as Record<string, unknown>
  return typeof o.name === 'string'
    ? { name: o.name, summary: typeof o.summary === 'string' ? o.summary : '', started_at: typeof o.started_at === 'string' ? o.started_at : '' }
    : null
}

function parseRunNow(v: unknown): RunNowWire[] {
  if (!Array.isArray(v)) return []
  return v.flatMap((e) => {
    if (!e || typeof e !== 'object') return []
    const o = e as Record<string, unknown>
    if (typeof o.run_id !== 'string') return []
    return [{
      run_id: o.run_id,
      current_tool: parseRunNowTool(o.current_tool),
      last_tool: parseRunNowTool(o.last_tool),
      last_event_at: typeof o.last_event_at === 'string' ? o.last_event_at : null,
    }]
  })
}

// ══ region: session menu / Dashboard History (host feature `run_menu`) ══════

/** One page of the Dashboard's History (`run_history_list`): the desktop's
 * `list_run_history` rows as they are. Sent just before the command's ack. */
export interface RunHistoryPageKind {
  kind: 'run_history_page'
  command_id: string | null
  rows: HistoryRun[]
}

/** The runs `runs_mark_all_seen` marked read (what its Undo restores). */
export interface RunsMarkedSeenKind {
  kind: 'runs_marked_seen'
  command_id: string | null
  run_ids: string[]
}

/** One repo of a project as `run_fetch_repos` lists it (host feature
 * `run_fetch`): its provider slug (`owner/repo`, the GitLab project path;
 * null = no provider coordinates) and its name. */
export interface FetchRepo {
  id: string
  name: string
  provider: string
  slug: string | null
}

/** The sessions a crash / power loss interrupted (host feature `run_recovery`):
 * the answer to `interrupted_runs_list`, and pushed without a `command_id`
 * whenever the set changes. */
export interface InterruptedRunsKind {
  kind: 'interrupted_runs'
  command_id: string | null
  runs: InterruptedRunWire[]
}

/** What `interrupted_runs_resume` did, one outcome per run (`error`: a short code). */
export interface InterruptedResumedKind {
  kind: 'interrupted_resumed'
  command_id: string | null
  results: ResumeResult[]
}

/** A project's repos a pasted issue / PR link may name (`run_fetch_repos`). */
export interface FetchReposKind {
  kind: 'fetch_repos'
  command_id: string | null
  project_id: string
  repos: FetchRepo[]
}

/** A run's own log (`run_log_read`): its path (home as `~`; null = no log
 * yet) and at most the end of the file. */
export interface RunLogKind {
  kind: 'run_log'
  command_id: string | null
  run_id: string
  path: string | null
  text: string
  size: number
  truncated: boolean
}

// ══ region: conductor & run attention ═══════════════════════════════════════

/** One worker of a conductor (mirror of Host `ConductorWorkerInfo`). */
export interface ConductorWorkerInfo {
  /** The worker's run id (opened like any run). */
  id: string
  role_label: string | null
  /** The run title without its `[role]` prefix. */
  title: string | null
  /** `running` | `idle` | `failed` | `cancelled` | `interrupted`. */
  status: string
  /** The raw run status (`done`, `error`, `fetched` …). */
  run_status: string
  /** Blocked on a permission prompt nobody answered yet. */
  awaiting_permission: boolean
  engine: string
  model: string | null
  last_activity_at: string | null
  project_id: string
}

/** A conductor's workers (host feature `conductor_workers`): pushed on
 * `conductor_workers_list` and whenever one of them changes. */
export interface ConductorWorkersKind {
  kind: 'conductor_workers'
  conductor_run_id: string
  /** null when the run has no conductor session. */
  max_workers: number | null
  /** Newest activity first. */
  workers: ConductorWorkerInfo[]
}

/** One liveness notice from the Host watchdog for a run. */
export interface RunAttentionNotice {
  key: string
  kind: string
  message: string
  params: { mins?: number; secs?: number; tool?: string }
}

/** `run_attention` — a watchdog liveness notice or clear (host feature `attention`). */
export interface RunAttentionKind {
  kind: 'run_attention'
  run_id: string
  key: string
  active: boolean
  notice: RunAttentionNotice | null
}

// ══ region: radar (T6) ══════════════════════════════════════════════════════

export type { MilestoneBoard } from '../lib/radarPhone.ts'

/** One saved board snapshot from the Delivery Radar. */
export interface RadarSnapshotWire {
  projectId: string
  /** Typed board payload (G19). Use `parseBoardJson` from `lib/radarPhone.ts` to parse. */
  board: import('../lib/radarPhone.ts').MilestoneBoard | null | unknown
  savedAt: number
}

export interface RadarKind {
  kind: 'radar'
  snapshots: RadarSnapshotWire[]
  /** Desktop done rules (stages, testers, hidden, hideUnassigned); absent from older Hosts. */
  doneRules?: unknown
  /** Desktop classification thresholds (dueSoonDays, staleDays, milestoneLagPct); absent from older Hosts. */
  thresholds?: unknown
  /** The projects with a linked GitHub Project board (the desktop radar's
   * scope); absent from a Host without {@link FEATURE_RADAR_ACTIONS}. */
  boards?: RadarBoardWire[]
  /** `radar_refresh`: the projects whose GitHub fetch failed (id → message). */
  errors?: Record<string, string>
}

/** A project the radar covers, and whether its board's Deadline field is mapped. */
export interface RadarBoardWire {
  project_id: string
  deadline_mapped: boolean
}

// ══ region: mentions (T4) ═══════════════════════════════════════════════════
// GitHub Mentions ({@link FEATURE_MENTIONS}).

/** One GitHub mention item (mirror of Host `MentionInfo`). */
export interface MentionInfo {
  key: string
  account_label: string
  account_login: string
  /** PullRequest | Issue | Discussion */
  kind: string
  owner: string
  repo: string
  number: number | null
  title: string
  html_url: string
  updated_at: string
  /** reply | fyi | done */
  category: string
  answered: boolean
  project_id: string | null
  project_name: string | null
  existing_run_id: string | null
  existing_run_status: string | null
  snippet: string | null
  author_login: string | null
  /** open | closed | merged */
  state: string
  // ---- G14 fields (absent from older Hosts; all optional) ----
  unread?: boolean
  triage_pending?: boolean
  summary?: string | null
  category_source?: string
  category_reason?: string | null
  newer_comments?: number
  reason?: string
  /** G14: URL of the trigger comment; use over `html_url` to open the anchor. */
  trigger_url?: string
  // ---- host feature `inbox_settings` (absent from older Hosts) ----
  /** Avatar of the comment's author. */
  trigger_avatar_url?: string
  /** When the trigger comment was written. */
  mentioned_at?: string
  /** When the user answered. */
  answered_at?: string
}

/** The GitHub mentions list ({@link FEATURE_MENTIONS}). */
export interface MentionListKind {
  kind: 'mentions'
  items: MentionInfo[]
  fetched_at: string | null
  refreshing: boolean
  failed_accounts: string[]
  error: string | null
  /** Why each failed account failed (host feature `inbox_settings`). */
  account_errors: AccountErrorInfo[]
  /** How many days back mentions are looked at; null from older Hosts. */
  lookback_days: number | null
  /** Background AI sorting is on; null from older Hosts. */
  ai_triage: boolean | null
}

/** One muted mention thread / repo ("Not interested"). */
export interface MentionMuteInfo {
  scope: 'thread' | 'repo'
  /** The mention key (thread) or `owner/repo` (repo). */
  target: string
  label: string
  muted_at: string
}

/** The muted list (host feature `mention_actions`): pushed on
 * `mention_mutes_list` and after `mention_mute` / `mention_unmute`. */
export interface MentionMutesKind {
  kind: 'mention_mutes'
  /** Newest first. */
  mutes: MentionMuteInfo[]
}

// ══ region: slack (T5) ══════════════════════════════════════════════════════
// Slack Threads ({@link FEATURE_SLACK}).

/** One Slack thread summary row. */
export interface SlackThreadSummaryInfo {
  id: string
  title: string
  workspace: string | null
  channel: string | null
  preview: string
  fetch_status: string
  new_count: number
  reply_count: number
  updated_at: string
  project_id: string | null
  fetched_at: string | null
  // ---- P23 (absent from an older Host: defaults below) ----
  /** The title was set in Devdy. */
  title_custom: boolean
  /** The thread's Slack link ("Open in Slack"). */
  thread_url: string | null
  last_reply_at: string | null
  /** Most recent senders first, at most three. */
  participants: SlackParticipantInfo[]
  participant_count: number
  last_author: string | null
  /** First line of the newest message, plain text. */
  last_text: string | null
  /** The newest message is the user's own; null = unknown. */
  last_by_me: boolean | null
  // ---- host feature `slack_parity` (absent from an older Host: defaults) ----
  /** `acme.slack.com`, for `<#C…>` channel links. */
  workspace_domain: string | null
  /** The Slack workspace id (customers are per workspace). */
  team_id: string | null
  fetch_error_code: string | null
  /** The English detail of the last job's failure. */
  fetch_error: string | null
  /** Warning codes the last job left. */
  warnings: string[]
  /** An old snapshot not re-fetched from Slack yet. */
  legacy: boolean
  /** Linked sessions whose run still exists. */
  linked_run_count: number
  /** Messages without a translation (host feature `slack_accounts`); absent = none, or an older Host. */
  untranslated_count?: number
  /** Host feature `discord_threads`; absent or unknown = read off `thread_url`, else Slack. */
  provider: ThreadProvider
}

/** One sender on a thread row. */
export interface SlackParticipantInfo {
  user_id: string | null
  name: string
  /** Public https Slack CDN URL. */
  avatar_url: string | null
  is_bot: boolean
}

/** A file attached to a Slack message: metadata and its Slack page. */
export interface SlackFileInfo {
  name: string
  size: number
  mimetype: string | null
  permalink: string | null
  // ---- host feature `slack_parity` (absent from an older Host: defaults) ----
  /** Devdy's id of the file (what `slack_file_get` asks for). */
  id: string | null
  title: string | null
  filetype: string | null
  /** `done` | `pending` | `error` | `too_large` | `unavailable`; null = unknown. */
  download_status: string | null
  /** A downloaded image the Host hands over with `slack_file_get`. */
  is_image: boolean
  width: number | null
  height: number | null
}

/** One reaction chip of a Slack message. */
export interface SlackReactionInfo {
  name: string
  count: number
}

/** A user a thread names (sender or `<@U…>` mention). */
export interface SlackUserInfo {
  name: string
  real_name: string | null
  avatar_url: string | null
  is_bot: boolean
}

/** One Slack message inside a thread detail. */
export interface SlackMessageInfo {
  ts: string
  author_name: string
  /** Slack mrkdwn: the translation when there is one. */
  text: string
  posted_at: string
  is_bot: boolean
  user_id: string | null
  avatar_url: string | null
  /** The original when `text` is a translation. */
  text_original: string | null
  /** Slack subtype (`tombstone` = deleted parent). */
  subtype: string | null
  edited: boolean
  files: SlackFileInfo[]
  // ---- host feature `slack_parity` (absent from an older Host: null / []) ----
  /** `pending` | `done` | `skipped` | `error`. */
  translate_status: string | null
  translate_error: string | null
  reactions: SlackReactionInfo[]
}

/** Full thread detail including messages. */
export interface SlackThreadDetailInfo extends SlackThreadSummaryInfo {
  messages: SlackMessageInfo[]
  /** user id → user, for `<@U…>` mentions. */
  users: Record<string, SlackUserInfo>
  /** channel id → name (without '#'). */
  channels: Record<string, string>
  /** The Slack user behind the desktop's token ("you"). */
  self_user_id: string | null
  /** A legacy snapshot's old markdown (host feature `slack_parity`). */
  legacy_content: string | null
}

/** The Slack thread list ({@link FEATURE_SLACK}). */
export interface SlackThreadListKind {
  kind: 'slack_thread_list'
  threads: SlackThreadSummaryInfo[]
  /** The search this list answers (host feature `slack_parity`); null = all. */
  query: string | null
}

/** A Slack job's progress (client feature {@link FEATURE_SLACK_LIVE}). */
export interface SlackProgressInfo {
  id: string
  status: string
  /** `queued` | `auth` | `messages` | `users` | `files` | `translate` | `done`. */
  phase: string
  done: number
  total: number | null
  error_code: string | null
}

/** A job moved on (client feature {@link FEATURE_SLACK_LIVE}). */
export interface SlackThreadProgressKind {
  kind: 'slack_thread_progress'
  progress: SlackProgressInfo
}

/** A thread was deleted on the Host. */
export interface SlackThreadRemovedKind {
  kind: 'slack_thread_removed'
  id: string
}

/** The Slack users marked as customers (host feature `slack_parity`). */
export interface SlackCustomersKind {
  kind: 'slack_customers'
  customers: { team_id: string; user_id: string }[]
}

/** Whether a Slack token is set up (host feature `slack_parity`). */
export interface SlackTokenStatusKind {
  kind: 'slack_token_status'
  /** Slack only. */
  state: 'ok' | 'none' | 'multiple'
  /** A Discord bot token is set up (host feature `discord_threads`); null = not said. */
  discord_token: boolean | null
}

/** A reply draft in English, answering `slack_reply_translate`. */
export interface SlackReplyTranslationKind {
  kind: 'slack_reply_translation'
  client_msg_id: string
  text: string | null
  error_code: string | null
}

/** A downloaded Slack image, base64 (host feature `slack_files`). */
export interface SlackFileDataKind {
  kind: 'slack_file_data'
  file_id: string
  mime: string
  data: string
}

/** A single Slack thread detail ({@link FEATURE_SLACK}). */
export interface SlackThreadDetailKind {
  kind: 'slack_thread_detail'
  thread: SlackThreadDetailInfo | null
}

// Linked sessions (host feature {@link FEATURE_LINKED_SESSIONS}).

/** What a session can be linked to. */
export type LinkKindWire = 'slack' | 'note' | 'todo'

/** A session linked to a Slack thread / note / todo: run metadata only. */
export interface LinkedRunInfo {
  run_id: string
  /** The run's current project. */
  project_id: string
  /** `manual` | `picker` | `created_from_thread` | `created_from_item` | `captured`. */
  source: string
  linked_at: string
  title: string | null
  /** `session` | `analyze_issue` | `review_pr` | `pr_fix`. */
  run_type: string
  ref_number: number | null
  /** `fetched` | `running` | `done` | `failed` | `cancelled` | `interrupted`. */
  status: string
  engine: string
  last_activity_at: string | null
}

/** The sessions linked to one target; pushed on `linked_runs_list` and after a
 * link change made from this Controller. */
export interface LinkedRunsKind {
  kind: 'linked_runs'
  link_kind: LinkKindWire
  item_id: string
  runs: LinkedRunInfo[]
}

/** A note / todo linked to a session (host `RunLinkedItemWire`). */
export interface RunLinkedItemInfo {
  kind: 'note' | 'todo'
  id: string
  /** A note's own title ('' when none); '' for a todo. */
  title: string
  /** Note body / todo text, cut short by the Host. */
  text: string
  done: boolean
  project_id: string | null
  linked_at: string
}

/** What one session is linked to (host feature `run_links`); pushed on
 * `run_links_list` and after a `linked_run_link`. */
export interface RunLinksKind {
  kind: 'run_links'
  run_id: string
  threads: SlackThreadSummaryInfo[]
  items: RunLinkedItemInfo[]
}

/** One user prompt of a run log ({@link PromptIndexKind}). */
export interface PromptIndexEntryInfo {
  /** Byte offset of its record: a history `from` cursor opens a window there. */
  offset: number
  /** Whitespace collapsed, cut a character past the jump list's label. */
  text: string
  ts: number | null
  images: number
}

/** Every user prompt of a run, oldest first (host feature `prompt_index`):
 * the Messages panel's whole-session list. `log_id` / `end` name the log read. */
export interface PromptIndexKind {
  kind: 'prompt_index'
  run_id: string
  prompts: PromptIndexEntryInfo[]
  log_id: string
  end: number
  /** Only the newest prompts are listed. */
  truncated: boolean
}

/** A tool call's full output read back from the run log (host feature
 * `tool_result`); `error` is `not_found` / `failed`. */
export interface ToolResultKind {
  kind: 'tool_result'
  run_id: string
  tool_use_id: string
  text: string | null
  truncated: boolean
  error: string | null
}

function toRunLinkedItem(v: unknown): RunLinkedItemInfo | null {
  if (!v || typeof v !== 'object') return null
  const r = v as Record<string, unknown>
  if ((r.kind !== 'note' && r.kind !== 'todo') || typeof r.id !== 'string') return null
  return {
    kind: r.kind,
    id: r.id,
    title: typeof r.title === 'string' ? r.title : '',
    text: typeof r.text === 'string' ? r.text : '',
    done: r.done === true,
    project_id: typeof r.project_id === 'string' ? r.project_id : null,
    linked_at: typeof r.linked_at === 'string' ? r.linked_at : '',
  }
}

function toLinkedRun(v: unknown): LinkedRunInfo | null {
  if (!v || typeof v !== 'object') return null
  const r = v as Record<string, unknown>
  if (typeof r.run_id !== 'string' || typeof r.project_id !== 'string') return null
  const str = (x: unknown, fallback = '') => (typeof x === 'string' ? x : fallback)
  return {
    run_id: r.run_id,
    project_id: r.project_id,
    source: str(r.source, 'manual'),
    linked_at: str(r.linked_at),
    title: typeof r.title === 'string' ? r.title : null,
    run_type: str(r.run_type, 'session'),
    ref_number: typeof r.ref_number === 'number' ? r.ref_number : null,
    status: str(r.status, 'fetched'),
    engine: str(r.engine),
    last_activity_at: typeof r.last_activity_at === 'string' ? r.last_activity_at : null,
  }
}

// ══ region: stream payload union & parser (one line / case per kind) ════════

/** Everything the Host can send the Controller inside a sealed `stream` frame. */
export type StreamPayload =
  | StreamKind
  | OutputKind
  | OutputBatchKind
  | PermissionRequestKind
  | DoneKind
  | HistoryKind
  | HistoryPageKind
  | NoticeKind
  | CommandAckKind
  | PermissionResolvedKind
  | SessionTokenKind
  | AuthResultKind
  | SlashCommandListKind
  | SavedPromptListKind
  | AppSettingsKind
  | DevicesKind
  | EngineModelOptionsKind
  | ProjectFileListKind
  | RunMetaKind
  | PlanUsageKind
  | RunListKind
  | ProjectListKind
  | TodoListKind
  | FocusSettingsKind
  | FocusAiResultKind
  | DeviceSyncDevicesKind
  | DeviceSyncProgressKind
  | DeviceSyncResultKind
  | NoteListKind
  | ProjectTogglesKind
  | NoteKind
  | PushConfigKind
  | AppearanceKind
  | PrInboxKind
  | ConductorWorkersKind
  | ProjectFileKind
  | RunAttentionKind
  | RadarKind
  | MentionListKind
  | MentionMutesKind
  | InboxPromptKind
  | SlackThreadListKind
  | SlackThreadDetailKind
  | SlackThreadProgressKind
  | SlackThreadRemovedKind
  | SlackCustomersKind
  | SlackTokenStatusKind
  | SlackReplyTranslationKind
  | SlackFileDataKind
  | LinkedRunsKind
  | RunLinksKind
  | ToolResultKind
  | PromptIndexKind
  | ProcessListKind
  | RunHistoryPageKind
  | RunsMarkedSeenKind
  | RunLogKind
  | FetchReposKind
  | InterruptedRunsKind
  | InterruptedResumedKind
  | ProjectSettingsKind
  | ProjectDetectedKind
  | LibraryKindFrame
  | LibraryItemKind
  | LibraryOutcomeKind
  | SkillFileKind
  | LibraryExportKind
  | LibraryGroupMembersKind
  | McpServersKind
  | McpTestResultKind
  | SettingsSnapshotKind
  | EnginesStatusKind
  | MyPrsKind

/**
 * Narrow a decoded stream payload. Returns `null` for anything with an
 * unrecognized `kind`, so callers never act on malformed frames.
 */
export function parseStreamPayload(json: unknown): StreamPayload | null {
  if (!json || typeof json !== 'object') return null
  const o = json as Record<string, unknown>
  switch (o.kind) {
    case 'stream':
      return typeof o.run_id === 'string'
        ? { kind: 'stream', run_id: o.run_id, event: o.event }
        : null
    case 'output':
      return typeof o.run_id === 'string' && typeof o.line === 'string'
        ? { kind: 'output', run_id: o.run_id, line: o.line, is_stderr: o.is_stderr === true }
        : null
    case 'output_batch': {
      if (typeof o.run_id !== 'string' || !Array.isArray(o.lines)) return null
      // Drop malformed entries rather than the whole batch: one bad line must not
      // cost the user the rest of the burst.
      const lines = (o.lines as unknown[])
        .filter((l): l is Record<string, unknown> => !!l && typeof l === 'object')
        .filter((l) => typeof l.line === 'string')
        .map((l) => ({ line: l.line as string, is_stderr: l.is_stderr === true }))
      return { kind: 'output_batch', run_id: o.run_id, lines }
    }
    case 'permission_request':
      return typeof o.run_id === 'string' &&
        typeof o.request_id === 'string' &&
        typeof o.tool === 'string'
        ? {
            kind: 'permission_request',
            run_id: o.run_id,
            request_id: o.request_id,
            tool: o.tool,
            input: o.input,
            cwd: typeof o.cwd === 'string' ? o.cwd : null,
            once_only: o.once_only === true,
            conductor_run_id: typeof o.conductor_run_id === 'string' ? o.conductor_run_id : null,
          }
        : null
    case 'done':
      return typeof o.run_id === 'string' && typeof o.status === 'string'
        ? { kind: 'done', run_id: o.run_id, status: o.status }
        : null
    case 'history':
      return typeof o.run_id === 'string' && Array.isArray(o.lines)
        ? {
            kind: 'history',
            run_id: o.run_id,
            lines: (o.lines as unknown[]).map(String),
            done: o.done === true,
          }
        : null
    case 'history_page':
      return typeof o.run_id === 'string' &&
        Array.isArray(o.lines) &&
        (o.mode === 'tail' || o.mode === 'before' || o.mode === 'after' || o.mode === 'from') &&
        typeof o.start === 'number' &&
        typeof o.end === 'number'
        ? {
            kind: 'history_page',
            run_id: o.run_id,
            lines: (o.lines as unknown[]).map(String),
            done: o.done === true,
            mode: o.mode,
            start: o.start,
            end: o.end,
            has_older: o.has_older === true,
            has_newer: o.has_newer === true,
            log_id: typeof o.log_id === 'string' ? o.log_id : '',
            reset: o.reset === true,
            preamble: typeof o.preamble === 'string' ? o.preamble : null,
          }
        : null
    case 'notice':
      return typeof o.text === 'string'
        ? { kind: 'notice', run_id: typeof o.run_id === 'string' ? o.run_id : null, text: o.text }
        : null
    case 'command_ack':
      return typeof o.command_id === 'string' &&
        typeof o.action === 'string' &&
        typeof o.accepted === 'boolean'
        ? {
            kind: 'command_ack',
            command_id: o.command_id,
            action: o.action,
            accepted: o.accepted,
            reason: typeof o.reason === 'string' ? o.reason : null,
            run_id: typeof o.run_id === 'string' ? o.run_id : null,
            item_id: typeof o.item_id === 'string' ? o.item_id : null,
            count: typeof o.count === 'number' ? o.count : null,
          }
        : null
    case 'permission_resolved':
      return typeof o.run_id === 'string' &&
        typeof o.request_id === 'string' &&
        typeof o.accepted === 'boolean'
        ? {
            kind: 'permission_resolved',
            run_id: o.run_id,
            request_id: o.request_id,
            accepted: o.accepted,
            reason: typeof o.reason === 'string' ? o.reason : null,
            remembered: typeof o.remembered === 'boolean' ? o.remembered : null,
          }
        : null
    case 'session_token':
      return typeof o.token === 'string' &&
        typeof o.run_id === 'string' &&
        typeof o.rendezvous_code === 'string'
        ? {
            kind: 'session_token',
            token: o.token,
            run_id: o.run_id,
            rendezvous_code: o.rendezvous_code,
            idle_expires_at: typeof o.idle_expires_at === 'number' ? o.idle_expires_at : 0,
            host_features: Array.isArray(o.host_features)
              ? o.host_features.filter((f): f is string => typeof f === 'string')
              : [],
            host_locale: typeof o.host_locale === 'string' ? o.host_locale : null,
            ...(typeof o.host_version === 'string' && o.host_version ? { host_version: o.host_version } : {}),
          }
        : null
    case 'auth_result':
      return typeof o.ok === 'boolean' && typeof o.run_id === 'string'
        ? {
            kind: 'auth_result',
            ok: o.ok,
            run_id: o.run_id,
            reason: typeof o.reason === 'string' ? o.reason : null,
          }
        : null
    case 'slash_command_list':
      return Array.isArray(o.commands)
        ? { kind: 'slash_command_list', commands: (o.commands as unknown[]).filter(isSlashCommand) }
        : null
    case 'saved_prompt_list':
      return Array.isArray(o.prompts)
        ? { kind: 'saved_prompt_list', prompts: (o.prompts as unknown[]).filter(isSavedPrompt) }
        : null
    case 'app_settings':
      return o.settings && typeof o.settings === 'object' && !Array.isArray(o.settings)
        ? {
            kind: 'app_settings',
            settings: Object.fromEntries(
              Object.entries(o.settings as Record<string, unknown>).filter(
                (e): e is [string, string] => typeof e[1] === 'string',
              ),
            ),
          }
        : null
    case 'devices':
      return Array.isArray(o.devices)
        ? {
            kind: 'devices',
            devices: (o.devices as unknown[]).flatMap((d) => {
              const r = d as Record<string, unknown> | null
              if (!r || typeof r.id !== 'string' || typeof r.created_at !== 'string') return []
              return [
                {
                  id: r.id,
                  label: typeof r.label === 'string' ? r.label : '',
                  created_at: r.created_at,
                  last_ok_at: typeof r.last_ok_at === 'string' ? r.last_ok_at : null,
                },
              ]
            }),
          }
        : null
    case 'engine_model_options': {
      if (!Array.isArray(o.engines)) return null
      // Drop malformed entries rather than the whole list: one bad model must
      // not cost the user every other model the Host discovered.
      const models = (v: unknown): FetchedModel[] =>
        (Array.isArray(v) ? v : [])
          .filter((m): m is Record<string, unknown> => !!m && typeof m === 'object')
          .filter((m) => typeof m.value === 'string' && typeof m.label === 'string')
          .map((m) => ({
            value: m.value as string,
            label: m.label as string,
            ...(typeof m.description === 'string' ? { description: m.description } : {}),
          }))
      const accounts: ClaudeAccountChoice[] = (
        Array.isArray(o.claude_accounts) ? o.claude_accounts : []
      )
        .filter((a): a is Record<string, unknown> => !!a && typeof a === 'object')
        .filter((a) => typeof a.id === 'string' && typeof a.label === 'string')
        .map((a) => ({
          id: a.id as string,
          label: a.label as string,
          is_default: a.is_default === true,
          email: typeof a.email === 'string' ? a.email : null,
        }))
      return {
        kind: 'engine_model_options',
        engines: (o.engines as unknown[]).filter(isEngineModelOption),
        claude_models: models(o.claude_models),
        codex_models: models(o.codex_models),
        claude_accounts: accounts,
      }
    }
    case 'project_file_list': {
      if (typeof o.run_id !== 'string' || !Array.isArray(o.files)) return null
      const result: ProjectFileListKind = {
        kind: 'project_file_list',
        run_id: o.run_id,
        files: (o.files as unknown[]).filter((f): f is string => typeof f === 'string'),
      }
      // `dirs`: all directories including empty ones (new Hosts only).
      if (Array.isArray(o.dirs)) {
        const dirs = (o.dirs as unknown[]).filter((d): d is string => typeof d === 'string')
        if (dirs.length > 0) result.dirs = dirs
      }
      // Wire: `file_git_status` is a path → letter map (Rust `HashMap<String, String>`).
      const raw = o.file_git_status
      if (raw && typeof raw === 'object' && !Array.isArray(raw)) {
        const status: Record<string, GitStatus> = {}
        for (const [path, code] of Object.entries(raw as Record<string, unknown>)) {
          if (typeof code === 'string' && /^[MADR?]$/.test(code)) status[path] = code as GitStatus
        }
        if (Object.keys(status).length > 0) result.file_git_status = status
      }
      return result
    }
    case 'run_meta':
      return typeof o.run_id === 'string'
        ? {
            kind: 'run_meta',
            run_id: o.run_id,
            engine: typeof o.engine === 'string' ? o.engine : null,
            model: typeof o.model === 'string' ? o.model : null,
            permission_mode: typeof o.permission_mode === 'string' ? o.permission_mode : null,
            claude_account_id:
              typeof o.claude_account_id === 'string' ? o.claude_account_id : null,
            model_pin: typeof o.model_pin === 'string' ? o.model_pin : null,
            default_engine: typeof o.default_engine === 'string' ? o.default_engine : null,
            default_model: typeof o.default_model === 'string' ? o.default_model : null,
            allowed_tools: Array.isArray(o.allowed_tools)
              ? (o.allowed_tools as unknown[]).filter((t) => typeof t === 'string') as string[]
              : null,
          }
        : null
    case 'run_list':
      return Array.isArray(o.runs)
        ? {
            kind: 'run_list',
            runs: (o.runs as unknown[]).filter(isRunInfo),
            workers: Array.isArray(o.workers) ? (o.workers as unknown[]).filter(isRunInfo) : [],
          }
        : null
    case 'project_settings':
      return parseProjectSettings(o)
    case 'project_detected':
      return parseProjectDetected(o)
    case 'library':
      return parseLibrary(o)
    case 'library_item':
      return parseLibraryItem(o)
    case 'library_outcome':
      return parseLibraryOutcome(o)
    case 'skill_file':
      return parseSkillFile(o)
    case 'library_export':
      return parseLibraryExport(o)
    case 'library_group_members':
      return parseLibraryGroupMembers(o)
    case 'mcp_servers':
      return parseMcpServers(o)
    case 'mcp_test_result':
      return parseMcpTestResult(o)
    case 'settings_snapshot':
      return parseSettingsSnapshot(o)
    case 'engines_status':
      return parseEnginesStatus(o)
    case 'project_list':
      return Array.isArray(o.projects)
        ? { kind: 'project_list', projects: (o.projects as unknown[]).filter(isProjectInfo).map(projectRow) }
        : null
    case 'plan_usage': {
      // Subscription usage badges (Claude + Codex). Each field is a serialized
      // `stats::BudgetStatus` or null; pass through only well-formed objects so
      // a malformed provider degrades to "no data" instead of dropping the frame.
      const asBudget = (v: unknown): PlanBudget | null =>
        v && typeof v === 'object' && typeof (v as Record<string, unknown>).source === 'string'
          ? (v as PlanBudget)
          : null
      const asWindow = (v: unknown): PlanWindowWire | null => {
        if (!v || typeof v !== 'object') return null
        const w = v as Record<string, unknown>
        if (typeof w.percent !== 'number' || !Number.isFinite(w.percent)) return null
        return {
          percent: w.percent,
          is_warning: w.is_warning === true,
          is_over: w.is_over === true,
          reset: typeof w.reset === 'string' ? w.reset : null,
          captured_at: typeof w.captured_at === 'string' ? w.captured_at : null,
          is_stale: w.is_stale === true,
          rolled_over: w.rolled_over === true,
        }
      }
      const asWindows = (v: unknown): PlanWindowsWire | null => {
        if (!v || typeof v !== 'object') return null
        const w = v as Record<string, unknown>
        return {
          five_hour: asWindow(w.five_hour),
          week: asWindow(w.week),
          plan: typeof w.plan === 'string' ? w.plan : null,
        }
      }
      // Drop malformed account entries rather than the whole list, so one bad
      // row cannot cost the user every other account's headroom.
      const accounts = (Array.isArray(o.claude_accounts) ? o.claude_accounts : [])
        .filter((a): a is Record<string, unknown> => !!a && typeof a === 'object')
        .filter((a) => typeof a.id === 'string' && typeof a.label === 'string')
        .map((a) => ({
          id: a.id as string,
          label: a.label as string,
          active: a.active === true,
          budget: asBudget(a.budget),
          windows: asWindows(a.windows),
        }))
      return {
        kind: 'plan_usage',
        claude: asBudget(o.claude),
        codex: asBudget(o.codex),
        claude_account: typeof o.claude_account === 'string' ? o.claude_account : null,
        claude_accounts: accounts,
        claude_windows: asWindows(o.claude_windows),
        codex_windows: asWindows(o.codex_windows),
        refreshing: o.refreshing === true,
      }
    }
    case 'todo_list':
      return Array.isArray(o.todos)
        ? { kind: 'todo_list', todos: (o.todos as unknown[]).filter(isTodoInfo) }
        : null
    case 'device_sync_devices':
    case 'device_sync_progress':
    case 'device_sync_result':
      return parseDeviceSyncFrame(o)
    case 'focus_ai_result': {
      if (typeof o.request_id !== 'string' || typeof o.ok !== 'boolean') return null
      const r = o.result as Record<string, unknown> | null | undefined
      const result =
        o.ok && r && typeof r === 'object' && typeof r.title === 'string'
          ? {
              title: r.title,
              due_date: typeof r.due_date === 'string' ? r.due_date : null,
              due_time: typeof r.due_time === 'string' ? r.due_time : null,
              due_evidence: typeof r.due_evidence === 'string' ? r.due_evidence : null,
              priority: (r.priority === 1 || r.priority === 3 ? r.priority : 2) as TodoPriority,
              estimate_min: typeof r.estimate_min === 'number' ? r.estimate_min : 0,
              reason: typeof r.reason === 'string' ? r.reason : '',
            }
          : null
      return {
        kind: 'focus_ai_result',
        request_id: o.request_id,
        ai_kind: typeof o.ai_kind === 'string' ? o.ai_kind : '',
        ok: o.ok && !!result,
        result,
        error: typeof o.error === 'string' ? o.error : o.ok ? 'malformed' : 'failed',
      }
    }
    case 'focus_settings': {
      const settings = parseFocusSettings(o.settings)
      return settings ? { kind: 'focus_settings', settings } : null
    }
    case 'note_list':
      return Array.isArray(o.notes)
        ? {
            kind: 'note_list',
            notes: (o.notes as unknown[]).filter(isNoteSummary),
            project_id: typeof o.project_id === 'string' ? o.project_id : null,
            query: typeof o.query === 'string' ? o.query : null,
          }
        : null
    case 'note':
      return isNoteInfo(o.note) ? { kind: 'note', note: o.note } : null
    case 'push_config': {
      if (typeof o.vapid_public_key !== 'string' || !o.vapid_public_key) return null
      const switches = (raw: unknown): PushEventsWire => {
        const e = (raw ?? {}) as Record<string, unknown>
        const out: PushEventsWire = { pending: e.pending !== false, done: e.done !== false, failed: e.failed !== false }
        // Kept absent from a Host without Focus reminders (the row is hidden).
        if (typeof e.focus === 'boolean') out.focus = e.focus
        // Likewise quota alerts.
        if (typeof e.quota === 'boolean') out.quota = e.quota
        return out
      }
      return {
        kind: 'push_config',
        vapid_public_key: o.vapid_public_key,
        subscribed: o.subscribed === true,
        events: switches(o.events),
        device_events: o.device_events && typeof o.device_events === 'object' ? switches(o.device_events) : null,
      }
    }
    case 'project_toggles': {
      if (typeof o.project_id !== 'string') return null
      const items = (v: unknown): ToggleItem[] =>
        (Array.isArray(v) ? v : []).filter(isToggleItem).map((i) => ({
          id: i.id,
          name: i.name,
          enabled: i.enabled,
        }))
      const b = (o.builtin_devdy ?? {}) as Record<string, unknown>
      const bg = o.builtin_google && typeof o.builtin_google === 'object' ? o.builtin_google as Record<string, unknown> : null
      const defaultId = (v: unknown): string | undefined =>
        (Array.isArray(v) ? v : []).filter(isToggleItem).find((i) => (i as unknown as Record<string, unknown>).is_default === true)?.id
      const default_account_ids: DefaultAccountIds = {}
      for (const k of ['github', 'gitlab', 'aws', 'azure', 'cloudflare'] as const) {
        const id = defaultId(o[`${k}_accounts`])
        if (id) default_account_ids[k] = id
      }
      return {
        kind: 'project_toggles',
        project_id: o.project_id,
        mcp_servers: items(o.mcp_servers),
        skills: items(o.skills),
        rules: items(o.rules),
        builtin_devdy: { enabled: b.enabled !== false, global: b.global !== false },
        ...(bg ? { builtin_google: { enabled: bg.enabled !== false, global: bg.global !== false } } : {}),
        servers: items(o.servers),
        github_accounts: items(o.github_accounts),
        gitlab_accounts: items(o.gitlab_accounts),
        aws_accounts: items(o.aws_accounts),
        azure_accounts: items(o.azure_accounts),
        cloudflare_accounts: items(o.cloudflare_accounts),
        default_account_ids,
      }
    }
    case 'appearance':
      return typeof o.theme === 'string' && typeof o.color_theme === 'string'
        ? {
            kind: 'appearance',
            theme: o.theme,
            color_theme: o.color_theme,
            ...pickDefined(o, ['tone', 'softness', 'contrast', 'schedule', 'reduce_transparency'] as const),
          }
        : null
    case 'pr_inbox':
      return Array.isArray(o.items)
        ? {
            kind: 'pr_inbox',
            items: (o.items as unknown[]).flatMap((i) => {
              const pr = toPrInboxInfo(i)
              return pr ? [pr] : []
            }),
            fetched_at: typeof o.fetched_at === 'string' ? o.fetched_at : null,
            refreshing: o.refreshing === true,
            failed_accounts: Array.isArray(o.failed_accounts)
              ? o.failed_accounts.filter((a): a is string => typeof a === 'string')
              : [],
            error: typeof o.error === 'string' ? o.error : null,
            reviewed_elsewhere: (Array.isArray(o.reviewed_elsewhere) ? (o.reviewed_elsewhere as unknown[]) : []).flatMap((i) => {
              const pr = toPrInboxInfo(i)
              return pr ? [pr] : []
            }),
            accounts: (Array.isArray(o.accounts) ? (o.accounts as unknown[]) : []).flatMap((a) => {
              if (!a || typeof a !== 'object') return []
              const r = a as Record<string, unknown>
              return typeof r.label === 'string' ? [{ label: r.label, usable: r.usable === true }] : []
            }),
            poll_minutes: typeof o.poll_minutes === 'number' ? o.poll_minutes : null,
          }
        : null
    case 'my_prs':
      return Array.isArray(o.items)
        ? {
            kind: 'my_prs',
            items: (o.items as unknown[]).flatMap((i) => { const r = toMyPrItem(i); return r ? [r] : [] }),
            fetched_at: typeof o.fetched_at === 'string' ? o.fetched_at : null,
            refreshing: o.refreshing === true,
            failed_accounts: Array.isArray(o.failed_accounts)
              ? o.failed_accounts.filter((a): a is string => typeof a === 'string')
              : [],
            error: typeof o.error === 'string' ? o.error : null,
          }
        : null
    case 'conductor_workers':
      return typeof o.conductor_run_id === 'string' && Array.isArray(o.workers)
        ? {
            kind: 'conductor_workers',
            conductor_run_id: o.conductor_run_id,
            max_workers: typeof o.max_workers === 'number' ? o.max_workers : null,
            workers: (o.workers as unknown[]).flatMap((w) => {
              const info = toConductorWorkerInfo(w)
              return info ? [info] : []
            }),
          }
        : null
    case 'project_file': {
      if (typeof o.run_id !== 'string' || typeof o.request_id !== 'string' || typeof o.path !== 'string') return null
      const fk = o.file_kind === 'image' || o.file_kind === 'binary' ? o.file_kind : 'text'
      const s = (v: unknown) => (typeof v === 'string' ? v : null)
      return {
        kind: 'project_file',
        run_id: o.run_id,
        project_id: s(o.project_id),
        request_id: o.request_id,
        path: o.path,
        rel_path: s(o.rel_path),
        size: typeof o.size === 'number' ? o.size : 0,
        file_kind: fk,
        content: s(o.content),
        truncated: o.truncated === true,
        mime: s(o.mime),
        data_base64: s(o.data_base64),
        error: s(o.error),
      }
    }
    case 'run_attention':
      if (typeof o.run_id !== 'string' || typeof o.key !== 'string') return null
      return {
        kind: 'run_attention',
        run_id: o.run_id,
        key: o.key,
        active: o.active === true,
        notice: o.active === true && typeof o.notice_kind === 'string'
          ? {
              key: o.key,
              kind: o.notice_kind,
              message: typeof o.message === 'string' ? o.message : '',
              params: o.params && typeof o.params === 'object'
                ? (o.params as RunAttentionNotice['params'])
                : {},
            }
          : null,
      }
    case 'radar':
      return Array.isArray(o.snapshots)
        ? {
            kind: 'radar',
            snapshots: (o.snapshots as unknown[]).flatMap((s) => {
              if (!s || typeof s !== 'object') return []
              const snap = s as Record<string, unknown>
              if (typeof snap.projectId !== 'string' || typeof snap.savedAt !== 'number') return []
              return [{ projectId: snap.projectId, board: snap.board, savedAt: snap.savedAt }]
            }),
            doneRules: o.done_rules,
            thresholds: o.thresholds,
            ...(Array.isArray(o.boards)
              ? {
                  boards: (o.boards as unknown[]).flatMap((b) => {
                    const r = b as Record<string, unknown> | null
                    return r && typeof r.project_id === 'string'
                      ? [{ project_id: r.project_id, deadline_mapped: r.deadline_mapped === true }]
                      : []
                  }),
                }
              : {}),
            ...(o.errors && typeof o.errors === 'object' && !Array.isArray(o.errors)
              ? {
                  errors: Object.fromEntries(
                    Object.entries(o.errors as Record<string, unknown>).filter(
                      (e): e is [string, string] => typeof e[1] === 'string',
                    ),
                  ),
                }
              : {}),
          }
        : null
    case 'mentions':
      return Array.isArray(o.items)
        ? {
            kind: 'mentions',
            items: (o.items as unknown[]).flatMap((i) => {
              const m = toMentionInfo(i)
              return m ? [m] : []
            }),
            fetched_at: typeof o.fetched_at === 'string' ? o.fetched_at : null,
            refreshing: o.refreshing === true,
            failed_accounts: Array.isArray(o.failed_accounts)
              ? o.failed_accounts.filter((a): a is string => typeof a === 'string')
              : [],
            error: typeof o.error === 'string' ? o.error : null,
            account_errors: (Array.isArray(o.account_errors) ? (o.account_errors as unknown[]) : []).flatMap((e) => {
              if (!e || typeof e !== 'object') return []
              const r = e as Record<string, unknown>
              return typeof r.account_label === 'string' && typeof r.code === 'string'
                ? [{ account_label: r.account_label, code: r.code }]
                : []
            }),
            lookback_days: typeof o.lookback_days === 'number' ? o.lookback_days : null,
            ai_triage: typeof o.ai_triage === 'boolean' ? o.ai_triage : null,
          }
        : null
    case 'inbox_prompt':
      return (o.prompt_kind === 'review' || o.prompt_kind === 'rereview' || o.prompt_kind === 'check') && typeof o.prompt === 'string'
        ? {
            kind: 'inbox_prompt',
            prompt_kind: o.prompt_kind,
            saved_prompt_id: optStr(o.saved_prompt_id),
            prompt: o.prompt,
          }
        : null
    case 'mention_mutes':
      return Array.isArray(o.mutes)
        ? {
            kind: 'mention_mutes',
            mutes: (o.mutes as unknown[]).flatMap((m) => {
              if (!m || typeof m !== 'object') return []
              const r = m as Record<string, unknown>
              if ((r.scope !== 'thread' && r.scope !== 'repo') || typeof r.target !== 'string' || typeof r.label !== 'string') return []
              return [{
                scope: r.scope,
                target: r.target,
                label: r.label,
                muted_at: typeof r.muted_at === 'string' ? r.muted_at : '',
              }]
            }),
          }
        : null
    case 'slack_thread_list':
      return Array.isArray(o.threads)
        ? {
            kind: 'slack_thread_list',
            threads: (o.threads as unknown[]).flatMap((t) => {
              const s = toSlackThreadSummary(t)
              return s ? [s] : []
            }),
            query: optStr(o.query),
          }
        : null
    case 'slack_thread_detail': {
      const thread = o.thread ? toSlackThreadDetail(o.thread) : null
      return { kind: 'slack_thread_detail', thread }
    }
    case 'slack_thread_progress': {
      const p = o.progress as Record<string, unknown> | null
      if (!p || typeof p !== 'object' || typeof p.id !== 'string' || typeof p.status !== 'string' || typeof p.phase !== 'string') {
        return null
      }
      return {
        kind: 'slack_thread_progress',
        progress: {
          id: p.id,
          status: p.status,
          phase: p.phase,
          done: typeof p.done === 'number' ? p.done : 0,
          total: typeof p.total === 'number' ? p.total : null,
          error_code: optStr(p.error_code),
        },
      }
    }
    case 'slack_thread_removed':
      return typeof o.id === 'string' ? { kind: 'slack_thread_removed', id: o.id } : null
    case 'slack_customers':
      return Array.isArray(o.customers)
        ? {
            kind: 'slack_customers',
            customers: (o.customers as unknown[]).flatMap((c) => {
              const r = c as Record<string, unknown> | null
              return r && typeof r.team_id === 'string' && typeof r.user_id === 'string'
                ? [{ team_id: r.team_id, user_id: r.user_id }]
                : []
            }),
          }
        : null
    case 'slack_token_status':
      return o.state === 'ok' || o.state === 'none' || o.state === 'multiple'
        ? {
            kind: 'slack_token_status',
            state: o.state,
            discord_token: typeof o.discord_token === 'boolean' ? o.discord_token : null,
          }
        : null
    case 'slack_reply_translation':
      return typeof o.client_msg_id === 'string'
        ? {
            kind: 'slack_reply_translation',
            client_msg_id: o.client_msg_id,
            text: typeof o.text === 'string' ? o.text : null,
            error_code: optStr(o.error_code),
          }
        : null
    case 'slack_file_data':
      return typeof o.file_id === 'string' && typeof o.mime === 'string' && typeof o.data === 'string'
        ? { kind: 'slack_file_data', file_id: o.file_id, mime: o.mime, data: o.data }
        : null
    case 'linked_runs':
      return (o.link_kind === 'slack' || o.link_kind === 'note' || o.link_kind === 'todo') &&
        typeof o.item_id === 'string' &&
        Array.isArray(o.runs)
        ? {
            kind: 'linked_runs',
            link_kind: o.link_kind,
            item_id: o.item_id,
            runs: (o.runs as unknown[]).flatMap((r) => {
              const run = toLinkedRun(r)
              return run ? [run] : []
            }),
          }
        : null
    case 'prompt_index':
      return typeof o.run_id === 'string' && Array.isArray(o.prompts)
        ? {
            kind: 'prompt_index',
            run_id: o.run_id,
            prompts: (o.prompts as unknown[]).flatMap((v) => {
              if (!v || typeof v !== 'object') return []
              const r = v as Record<string, unknown>
              if (typeof r.offset !== 'number') return []
              return [
                {
                  offset: r.offset,
                  text: typeof r.text === 'string' ? r.text : '',
                  ts: typeof r.ts === 'number' ? r.ts : null,
                  images: typeof r.images === 'number' ? r.images : 0,
                },
              ]
            }),
            log_id: typeof o.log_id === 'string' ? o.log_id : '',
            end: typeof o.end === 'number' ? o.end : 0,
            truncated: o.truncated === true,
          }
        : null
    case 'tool_result':
      return typeof o.run_id === 'string' && typeof o.tool_use_id === 'string'
        ? {
            kind: 'tool_result',
            run_id: o.run_id,
            tool_use_id: o.tool_use_id,
            text: typeof o.text === 'string' ? o.text : null,
            truncated: o.truncated === true,
            error: typeof o.error === 'string' ? o.error : null,
          }
        : null
    case 'run_links':
      return typeof o.run_id === 'string' && Array.isArray(o.threads) && Array.isArray(o.items)
        ? {
            kind: 'run_links',
            run_id: o.run_id,
            threads: (o.threads as unknown[]).flatMap((t) => {
              const th = toSlackThreadSummary(t)
              return th ? [th] : []
            }),
            items: (o.items as unknown[]).flatMap((i) => {
              const it = toRunLinkedItem(i)
              return it ? [it] : []
            }),
          }
        : null
    case 'process_list':
      return Array.isArray(o.entries)
        ? {
            kind: 'process_list',
            entries: (o.entries as unknown[]).flatMap((e) => {
              if (!e || typeof e !== 'object') return []
              const r = e as Record<string, unknown>
              if (typeof r.id !== 'string' || typeof r.label !== 'string') return []
              const processes: RemoteChildProc[] = Array.isArray(r.processes)
                ? (r.processes as unknown[]).flatMap((p) => {
                    if (!p || typeof p !== 'object') return []
                    const rp = p as Record<string, unknown>
                    if (typeof rp.pid !== 'number' || typeof rp.ppid !== 'number') return []
                    return [
                      {
                        pid: rp.pid,
                        ppid: rp.ppid,
                        command: typeof rp.command === 'string' ? rp.command : '',
                        cpu: typeof rp.cpu === 'number' ? rp.cpu : 0,
                        rss_kb: typeof rp.rss_kb === 'number' ? rp.rss_kb : 0,
                        started_at: typeof rp.started_at === 'string' ? rp.started_at : undefined,
                        is_root: rp.is_root === true,
                      } satisfies RemoteChildProc,
                    ]
                  })
                : []
              const entry: RemoteProcEntry = {
                id: r.id,
                label: r.label,
                uptime_secs: typeof r.uptime_secs === 'number' ? r.uptime_secs : 0,
                state: typeof r.state === 'string' ? r.state : 'active',
                kind: typeof r.kind === 'string' ? r.kind : 'run',
                cpu: typeof r.cpu === 'number' ? r.cpu : 0,
                rss_kb: typeof r.rss_kb === 'number' ? r.rss_kb : 0,
                created_at: typeof r.created_at === 'string' ? r.created_at : '',
                processes,
              }
              if (typeof r.run_id === 'string') entry.run_id = r.run_id
              if (typeof r.project_name === 'string') entry.project_name = r.project_name
              if (typeof r.project_id === 'string') entry.project_id = r.project_id
              if (typeof r.pid === 'number') entry.pid = r.pid
              if (typeof r.ended_at === 'string') entry.ended_at = r.ended_at
              return [entry]
            }),
            cpu_history: Array.isArray(o.cpu_history)
              ? (o.cpu_history as unknown[]).filter((v): v is number => typeof v === 'number')
              : [],
            rss_history: Array.isArray(o.rss_history)
              ? (o.rss_history as unknown[]).filter((v): v is number => typeof v === 'number')
              : [],
            sys_mem_total: typeof o.sys_mem_total === 'number' ? o.sys_mem_total : undefined,
            sys_cpu_count: typeof o.sys_cpu_count === 'number' ? o.sys_cpu_count : undefined,
            activity: Array.isArray(o.activity)
              ? (o.activity as unknown[]).filter((v): v is number => typeof v === 'number')
              : undefined,
            run_now: parseRunNow(o.run_now),
            run_metrics: parseRunMetrics(o.run_metrics),
          }
        : null
    case 'run_history_page':
      return Array.isArray(o.rows)
        ? {
            kind: 'run_history_page',
            command_id: typeof o.command_id === 'string' ? o.command_id : null,
            rows: (o.rows as unknown[]).filter(isHistoryRun),
          }
        : null
    case 'runs_marked_seen':
      return Array.isArray(o.run_ids)
        ? {
            kind: 'runs_marked_seen',
            command_id: typeof o.command_id === 'string' ? o.command_id : null,
            run_ids: (o.run_ids as unknown[]).filter((v): v is string => typeof v === 'string'),
          }
        : null
    case 'fetch_repos':
      return typeof o.project_id === 'string' && Array.isArray(o.repos)
        ? {
            kind: 'fetch_repos',
            command_id: typeof o.command_id === 'string' ? o.command_id : null,
            project_id: o.project_id,
            repos: (o.repos as unknown[]).flatMap((v): FetchRepo[] => {
              const r = v && typeof v === 'object' ? (v as Record<string, unknown>) : null
              if (!r || typeof r.id !== 'string' || typeof r.name !== 'string') return []
              return [
                {
                  id: r.id,
                  name: r.name,
                  provider: typeof r.provider === 'string' ? r.provider : 'github',
                  slug: typeof r.slug === 'string' ? r.slug : null,
                },
              ]
            }),
          }
        : null
    case 'interrupted_runs':
      return Array.isArray(o.runs)
        ? {
            kind: 'interrupted_runs',
            command_id: typeof o.command_id === 'string' ? o.command_id : null,
            runs: (o.runs as unknown[]).flatMap((v) => parseInterruptedRunWire(v) ?? []),
          }
        : null
    case 'interrupted_resumed':
      return Array.isArray(o.results)
        ? {
            kind: 'interrupted_resumed',
            command_id: typeof o.command_id === 'string' ? o.command_id : null,
            results: (o.results as unknown[]).flatMap((v) => parseResumeResult(v) ?? []),
          }
        : null
    case 'run_log':
      return typeof o.run_id === 'string'
        ? {
            kind: 'run_log',
            command_id: typeof o.command_id === 'string' ? o.command_id : null,
            run_id: o.run_id,
            path: typeof o.path === 'string' ? o.path : null,
            text: typeof o.text === 'string' ? o.text : '',
            size: typeof o.size === 'number' ? o.size : 0,
            truncated: o.truncated === true,
          }
        : null
    default:
      return null
  }
}

/** One worker row with every optional field defaulted, or null when malformed. */
function toConductorWorkerInfo(v: unknown): ConductorWorkerInfo | null {
  if (!v || typeof v !== 'object') return null
  const o = v as Record<string, unknown>
  if (typeof o.id !== 'string' || typeof o.status !== 'string' || typeof o.engine !== 'string') return null
  const str = (x: unknown) => (typeof x === 'string' ? x : null)
  return {
    id: o.id,
    role_label: str(o.role_label),
    title: str(o.title),
    status: o.status,
    run_status: str(o.run_status) ?? o.status,
    awaiting_permission: o.awaiting_permission === true,
    engine: o.engine,
    model: str(o.model),
    last_activity_at: str(o.last_activity_at),
    project_id: str(o.project_id) ?? '',
  }
}

/** One mention row with every optional field defaulted, or null when malformed. */
function toMentionInfo(v: unknown): MentionInfo | null {
  if (!v || typeof v !== 'object') return null
  const o = v as Record<string, unknown>
  if (typeof o.key !== 'string' || typeof o.owner !== 'string' || typeof o.repo !== 'string' || typeof o.title !== 'string') {
    return null
  }
  const str = (x: unknown): string => (typeof x === 'string' ? x : '')
  const opt = (x: unknown): string | null => (typeof x === 'string' && x ? x : null)
  return {
    key: o.key,
    account_label: str(o.account_label),
    account_login: str(o.account_login),
    kind: str(o.kind),
    owner: o.owner,
    repo: o.repo,
    number: typeof o.number === 'number' ? o.number : null,
    title: o.title,
    html_url: str(o.html_url),
    updated_at: str(o.updated_at),
    category: str(o.category),
    answered: o.answered === true,
    project_id: opt(o.project_id),
    project_name: opt(o.project_name),
    existing_run_id: opt(o.existing_run_id),
    existing_run_status: opt(o.existing_run_status),
    snippet: opt(o.snippet),
    author_login: opt(o.author_login),
    state: str(o.state),
    unread: typeof o.unread === 'boolean' ? o.unread : undefined,
    triage_pending: typeof o.triage_pending === 'boolean' ? o.triage_pending : undefined,
    summary: opt(o.summary),
    category_source: typeof o.category_source === 'string' ? o.category_source : undefined,
    category_reason: opt(o.category_reason),
    newer_comments: typeof o.newer_comments === 'number' ? o.newer_comments : undefined,
    reason: typeof o.reason === 'string' ? o.reason : undefined,
    trigger_url: typeof o.trigger_url === 'string' ? o.trigger_url : undefined,
    trigger_avatar_url: typeof o.trigger_avatar_url === 'string' ? o.trigger_avatar_url : undefined,
    mentioned_at: typeof o.mentioned_at === 'string' ? o.mentioned_at : undefined,
    answered_at: typeof o.answered_at === 'string' ? o.answered_at : undefined,
  }
}

/** A string, or null when absent / empty. */
/** The listed fields of `o` that are present (an absent field stays absent). */
function pickDefined<K extends string>(o: Record<string, unknown>, keys: readonly K[]): Partial<Record<K, unknown>> {
  const out: Partial<Record<K, unknown>> = {}
  for (const k of keys) if (o[k] !== undefined) out[k] = o[k]
  return out
}

function optStr(x: unknown): string | null {
  return typeof x === 'string' && x ? x : null
}

function toSlackParticipant(v: unknown): SlackParticipantInfo | null {
  if (!v || typeof v !== 'object') return null
  const o = v as Record<string, unknown>
  if (typeof o.name !== 'string') return null
  return { user_id: optStr(o.user_id), name: o.name, avatar_url: optStr(o.avatar_url), is_bot: o.is_bot === true }
}

/** One Slack thread summary row, or null when malformed. */
function toSlackThreadSummary(v: unknown): SlackThreadSummaryInfo | null {
  if (!v || typeof v !== 'object') return null
  const o = v as Record<string, unknown>
  if (typeof o.id !== 'string' || typeof o.title !== 'string') return null
  const str = (x: unknown): string => (typeof x === 'string' ? x : '')
  const num = (x: unknown): number => (typeof x === 'number' && Number.isFinite(x) ? x : 0)
  return {
    id: o.id,
    title: o.title,
    workspace: optStr(o.workspace),
    channel: optStr(o.channel),
    preview: str(o.preview),
    fetch_status: str(o.fetch_status),
    new_count: num(o.new_count),
    reply_count: num(o.reply_count),
    updated_at: str(o.updated_at),
    project_id: optStr(o.project_id),
    fetched_at: optStr(o.fetched_at),
    title_custom: o.title_custom === true,
    thread_url: optStr(o.thread_url),
    last_reply_at: optStr(o.last_reply_at),
    participants: (Array.isArray(o.participants) ? o.participants : [])
      .map(toSlackParticipant)
      .filter((p): p is SlackParticipantInfo => p !== null),
    participant_count: num(o.participant_count),
    last_author: optStr(o.last_author),
    last_text: optStr(o.last_text),
    last_by_me: typeof o.last_by_me === 'boolean' ? o.last_by_me : null,
    workspace_domain: optStr(o.workspace_domain),
    team_id: optStr(o.team_id),
    fetch_error_code: optStr(o.fetch_error_code),
    fetch_error: optStr(o.fetch_error),
    warnings: (Array.isArray(o.warnings) ? o.warnings : []).filter((w): w is string => typeof w === 'string'),
    legacy: o.legacy === true,
    linked_run_count: num(o.linked_run_count),
    untranslated_count: typeof o.untranslated_count === 'number' ? num(o.untranslated_count) : undefined,
    provider: providerOf({
      provider: o.provider === 'slack' || o.provider === 'discord' ? o.provider : undefined,
      threadUrl: optStr(o.thread_url),
    }),
  }
}

function toSlackFile(v: unknown): SlackFileInfo | null {
  if (!v || typeof v !== 'object') return null
  const o = v as Record<string, unknown>
  if (typeof o.name !== 'string') return null
  return {
    name: o.name,
    size: typeof o.size === 'number' ? o.size : 0,
    mimetype: optStr(o.mimetype),
    permalink: optStr(o.permalink),
    id: optStr(o.id),
    title: optStr(o.title),
    filetype: optStr(o.filetype),
    download_status: optStr(o.download_status),
    is_image: o.is_image === true,
    width: typeof o.width === 'number' ? o.width : null,
    height: typeof o.height === 'number' ? o.height : null,
  }
}

/** One Slack thread detail (with messages), or null when malformed. */
export function toSlackThreadDetail(v: unknown): SlackThreadDetailInfo | null {
  const summary = toSlackThreadSummary(v)
  if (!summary) return null
  const o = v as Record<string, unknown>
  const str = (x: unknown): string => (typeof x === 'string' ? x : '')
  const messages: SlackMessageInfo[] = (Array.isArray(o.messages) ? o.messages : [])
    .filter((m): m is Record<string, unknown> => !!m && typeof m === 'object')
    .filter((m) => typeof m.ts === 'string')
    .map((m) => ({
      ts: m.ts as string,
      author_name: str(m.author_name),
      text: str(m.text),
      posted_at: str(m.posted_at),
      is_bot: m.is_bot === true,
      user_id: optStr(m.user_id),
      avatar_url: optStr(m.avatar_url),
      text_original: optStr(m.text_original),
      subtype: optStr(m.subtype),
      edited: m.edited === true,
      files: (Array.isArray(m.files) ? m.files : []).map(toSlackFile).filter((f): f is SlackFileInfo => f !== null),
      translate_status: optStr(m.translate_status),
      translate_error: optStr(m.translate_error),
      reactions: (Array.isArray(m.reactions) ? m.reactions : []).flatMap((r) => {
        const x = r as Record<string, unknown> | null
        return x && typeof x.name === 'string' && typeof x.count === 'number' ? [{ name: x.name, count: x.count }] : []
      }),
    }))
  const users: Record<string, SlackUserInfo> = {}
  if (o.users && typeof o.users === 'object') {
    for (const [id, u] of Object.entries(o.users as Record<string, unknown>)) {
      if (!u || typeof u !== 'object') continue
      const r = u as Record<string, unknown>
      if (typeof r.name !== 'string') continue
      users[id] = { name: r.name, real_name: optStr(r.real_name), avatar_url: optStr(r.avatar_url), is_bot: r.is_bot === true }
    }
  }
  const channels: Record<string, string> = {}
  if (o.channels && typeof o.channels === 'object') {
    for (const [id, name] of Object.entries(o.channels as Record<string, unknown>)) {
      if (typeof name === 'string') channels[id] = name
    }
  }
  return {
    ...summary,
    messages,
    users,
    channels,
    self_user_id: optStr(o.self_user_id),
    legacy_content: typeof o.legacy_content === 'string' ? o.legacy_content : null,
  }
}

function httpsUrl(v: unknown): string | null {
  return typeof v === 'string' && v.startsWith('https://') ? v : null
}

const MY_PR_GROUP_VALUES: readonly MyPrGroup[] = ['action', 'ready', 'waiting', 'draft']
const MY_PR_REVIEW_STATES: readonly MyPrReviewState[] = [
  'approved', 'approved_stale', 'changes_requested', 'commented', 'pending',
]
const MY_PR_ACTIVITY_KINDS: readonly MyPrActivity['kind'][] = ['approved', 'changes_requested', 'commented']

/** `v` when it is one of `known`, else `fallback` (a newer Host's value). */
function oneOf<T extends string>(known: readonly T[], v: unknown, fallback: T): T {
  return known.find((k) => k === v) ?? fallback
}

/** One authored PR; a row without its required fields is dropped. */
function toMyPrItem(v: unknown): MyPrItem | null {
  if (!v || typeof v !== 'object') return null
  const o = v as Record<string, unknown>
  if (
    typeof o.key !== 'string' ||
    typeof o.owner !== 'string' ||
    typeof o.repo !== 'string' ||
    typeof o.number !== 'number' ||
    typeof o.title !== 'string' ||
    typeof o.updated_at !== 'string'
  ) return null
  const htmlUrl = httpsUrl(o.html_url)
  if (!htmlUrl) return null
  const str = (x: unknown, fb = '') => (typeof x === 'string' ? x : fb)
  const optStr = (x: unknown) => (typeof x === 'string' ? x : null)
  const reviewers = Array.isArray(o.reviewers)
    ? (o.reviewers as unknown[]).flatMap((r): MyPrReviewer[] => {
        if (!r || typeof r !== 'object') return []
        const rr = r as Record<string, unknown>
        if (typeof rr.login !== 'string') return []
        return [{
          login: rr.login,
          kind: rr.kind === 'team' ? 'team' as const : 'user' as const,
          avatar_url: httpsUrl(rr.avatar_url),
          is_bot: rr.is_bot === true,
          state: oneOf(MY_PR_REVIEW_STATES, rr.state, 'pending'),
          submitted_at: optStr(rr.submitted_at),
        }]
      })
    : []
  const threads = Array.isArray(o.threads)
    ? (o.threads as unknown[]).flatMap((t): MyPrThread[] => {
        if (!t || typeof t !== 'object') return []
        const tt = t as Record<string, unknown>
        if (typeof tt.author !== 'string' || typeof tt.body !== 'string' || typeof tt.created_at !== 'string') return []
        return [{
          author: tt.author,
          is_bot: tt.is_bot === true,
          path: optStr(tt.path),
          line: typeof tt.line === 'number' ? tt.line : null,
          body: tt.body,
          created_at: tt.created_at,
          url: httpsUrl(tt.url),
        }]
      })
    : []
  let last_activity: MyPrActivity | null = null
  if (o.last_activity && typeof o.last_activity === 'object') {
    const la = o.last_activity as Record<string, unknown>
    if (typeof la.author === 'string' && typeof la.body === 'string' && typeof la.at === 'string') {
      last_activity = {
        author: la.author,
        kind: oneOf(MY_PR_ACTIVITY_KINDS, la.kind, 'commented'),
        body: la.body,
        at: la.at,
      }
    }
  }
  return {
    key: o.key,
    owner: o.owner,
    repo: o.repo,
    number: o.number,
    title: o.title,
    html_url: htmlUrl,
    draft: o.draft === true,
    created_at: optStr(o.created_at),
    updated_at: o.updated_at,
    account_label: str(o.account_label),
    project_name: optStr(o.project_name),
    group: oneOf(MY_PR_GROUP_VALUES, o.group, 'waiting'),
    review_decision: optStr(o.review_decision),
    ci_state: optStr(o.ci_state),
    conflict: o.conflict === true,
    reviewers,
    threads,
    unresolved_count: typeof o.unresolved_count === 'number' ? o.unresolved_count : 0,
    bot_comment_count: typeof o.bot_comment_count === 'number' ? o.bot_comment_count : 0,
    last_activity,
  }
}

/** One PR row with every optional field defaulted, or null when malformed. */
function toPrInboxInfo(v: unknown): PrInboxInfo | null {
  if (!v || typeof v !== 'object') return null
  const o = v as Record<string, unknown>
  if (
    typeof o.key !== 'string' ||
    typeof o.owner !== 'string' ||
    typeof o.repo !== 'string' ||
    typeof o.number !== 'number' ||
    typeof o.title !== 'string'
  ) {
    return null
  }
  const str = (x: unknown): string => (typeof x === 'string' ? x : '')
  const opt = (x: unknown): string | null => (typeof x === 'string' && x ? x : null)
  return {
    key: o.key,
    owner: o.owner,
    repo: o.repo,
    number: o.number,
    title: o.title,
    html_url: str(o.html_url),
    author_login: str(o.author_login),
    author_avatar_url: opt(o.author_avatar_url),
    author_is_bot: o.author_is_bot === true,
    draft: o.draft === true,
    labels: Array.isArray(o.labels) ? o.labels.filter((l): l is string => typeof l === 'string') : [],
    updated_at: str(o.updated_at),
    mapped: o.mapped === true,
    project_id: opt(o.project_id),
    project_name: opt(o.project_name),
    account_label: str(o.account_label),
    existing_run_id: opt(o.existing_run_id),
    existing_run_status: opt(o.existing_run_status),
    updated_since_review: o.updated_since_review === true,
    review_decision: opt(o.review_decision),
    ci_state: opt(o.ci_state),
    additions: typeof o.additions === 'number' ? o.additions : null,
    deletions: typeof o.deletions === 'number' ? o.deletions : null,
    requested_reviewers: Array.isArray(o.requested_reviewers)
      ? (o.requested_reviewers as unknown[])
        .filter((r): r is Record<string, unknown> => !!r && typeof r === 'object' && typeof (r as Record<string, unknown>).login_or_slug === 'string')
        .map(r => ({
          login_or_slug: r.login_or_slug as string,
          kind: r.kind === 'team' ? 'team' as const : 'user' as const,
          avatar_url: typeof r.avatar_url === 'string' ? r.avatar_url : null,
        }))
      : undefined,
    reviewer_accounts: Array.isArray(o.reviewer_accounts)
      ? (o.reviewer_accounts as unknown[])
        .filter((a): a is Record<string, unknown> => !!a && typeof a === 'object' && typeof (a as Record<string, unknown>).account_label === 'string')
        .map(a => ({
          account_label: a.account_label as string,
        }))
      : undefined,
    reviewed_elsewhere_by: opt(o.reviewed_elsewhere_by),
  }
}

/** Narrow one todo row; drops anything missing required fields. */
function isTodoInfo(v: unknown): v is TodoInfo {
  if (!v || typeof v !== 'object') return false
  const o = v as Record<string, unknown>
  return (
    typeof o.id === 'string' &&
    typeof o.text === 'string' &&
    typeof o.done === 'boolean' &&
    typeof o.created_at === 'string'
  )
}

/** Narrow one note row. */
function isNoteInfo(v: unknown): v is NoteInfo {
  if (!v || typeof v !== 'object') return false
  const o = v as Record<string, unknown>
  return (
    typeof o.id === 'string' &&
    typeof o.title === 'string' &&
    typeof o.content === 'string' &&
    typeof o.updated_at === 'string'
  )
}

/** Narrow one note-list row. */
function isNoteSummary(v: unknown): v is NoteSummary {
  if (!v || typeof v !== 'object') return false
  const o = v as Record<string, unknown>
  return (
    typeof o.id === 'string' &&
    typeof o.title === 'string' &&
    typeof o.preview === 'string' &&
    typeof o.updated_at === 'string'
  )
}

/** Narrow one switch row. */
function isToggleItem(v: unknown): v is ToggleItem {
  if (!v || typeof v !== 'object') return false
  const o = v as Record<string, unknown>
  return typeof o.id === 'string' && typeof o.name === 'string' && typeof o.enabled === 'boolean'
}

/** Narrow one slash-command row. */
function isSlashCommand(v: unknown): v is SlashCommand {
  if (!v || typeof v !== 'object') return false
  const o = v as Record<string, unknown>
  return typeof o.name === 'string'
}

/** Narrow one saved-prompt row. */
function isSavedPrompt(v: unknown): v is SavedPromptInfo {
  if (!v || typeof v !== 'object') return false
  const o = v as Record<string, unknown>
  return typeof o.id === 'string' && typeof o.title === 'string' && typeof o.body === 'string'
}

/** Narrow one engine/model-options row (drops rows without a valid models list). */
function isEngineModelOption(v: unknown): v is EngineModelOption {
  if (!v || typeof v !== 'object') return false
  const o = v as Record<string, unknown>
  if (typeof o.id !== 'string' || typeof o.label !== 'string') return false
  if (!Array.isArray(o.models)) return false
  return true
}

/** Narrow one project row; drops anything missing required fields. */
function isProjectInfo(v: unknown): v is ProjectInfo {
  if (!v || typeof v !== 'object') return false
  const o = v as Record<string, unknown>
  return typeof o.id === 'string' && typeof o.name === 'string' && typeof o.path === 'string'
}

/** A project row with only the known fields (`links` narrowed). */
function projectRow(p: ProjectInfo): ProjectInfo {
  const links = parseProjectLinks(p.links)
  const row: ProjectInfo = links ? { id: p.id, name: p.name, path: p.path, links } : { id: p.id, name: p.name, path: p.path }
  if (typeof p.conflicts === 'number' && Number.isFinite(p.conflicts) && p.conflicts > 0) row.conflicts = Math.floor(p.conflicts)
  return row
}

/** Narrow one run-list row; drops anything missing the required fields. */
function isRunInfo(v: unknown): v is RunInfo {
  if (!v || typeof v !== 'object') return false
  const o = v as Record<string, unknown>
  return (
    typeof o.id === 'string' &&
    typeof o.project_id === 'string' &&
    typeof o.project_name === 'string' &&
    typeof o.type === 'string' &&
    typeof o.status === 'string' &&
    typeof o.engine === 'string' &&
    typeof o.created_at === 'string'
  )
}

/** A History row as the Host sends it (camelCase, like the desktop's). */
function isHistoryRun(v: unknown): v is HistoryRun {
  if (!v || typeof v !== 'object') return false
  const o = v as Record<string, unknown>
  return (
    typeof o.runId === 'string' &&
    typeof o.projectId === 'string' &&
    typeof o.projectName === 'string' &&
    typeof o.runType === 'string' &&
    typeof o.status === 'string' &&
    typeof o.lastActivityAt === 'string'
  )
}

// ---- Commands the Controller may send (SRS §5.2 / FR-009 allow-list) ----

/**
 * The permission decisions a Controller may send (BR-016/SEC-011/AC-17 v1.2).
 * The scope is always explicit: `*_once` answers this request only, `*_always`
 * takes the desktop's "remember" path (standing per-project choice).
 */
export type RemoteDecision = 'allow_once' | 'deny_once' | 'allow_always' | 'deny_always'

/**
 * AskUserQuestion answers: `{ question text: selected answer }`. Multiple
 * selections for one question are joined with ", " (mirrors the desktop
 * `PermissionPrompt.vue`). Only ever sent with an `allow_once` decision.
 */
export type QuestionAnswers = Record<string, string>

/** How the first sealed frame after a (re)join was keyed — lets the Host pick
 * the right secret2 for the OTP gate (`otp` on pairing, `session` on reconnect). */
export type AuthMode = 'otp' | 'session'

/** A file/image attachment embedded (base64) in a turn (no Tauri fs). */
export interface CmdAttachment {
  name: string
  mime: string
  data_base64: string
}

// The actions a command may carry, one union per domain (remote-desktop plan
// §3.1): a track adds its actions to its own union only. Every action must also
// be on the Host's allow-list (src-tauri/src/remote/command.rs `ALLOW_LIST`).

/** Runs, transcript, permissions and the composer. */
export type CoreAction =
  | 'respond_permission'
  | 'start_run'
  | 'cancel_run'
  | 'send_chat_message'
  | 'prewarm_run'
  | 'release_prewarm'
  | 'set_run_meta'
  | 'set_run_model_pin'
  | 'set_run_engine'
  | 'request_history'
  | 'list_runs'
  | 'list_projects'
  | 'list_slash_commands'
  | 'list_engine_models'
  | 'list_project_files'
  | 'list_plan_usage'
  | 'list_saved_prompts'
  | 'open_run'
  | 'close_run'
  // Inbox: re-send every open permission prompt.
  | 'list_pending'
  // The user saw a run's result (host feature `seen`).
  | 'run_seen'

/** Data features (a Controller that advertised FEATURE_DATA). */
export type DataAction =
  | 'todo_list'
  | 'todo_add'
  | 'todo_update'
  | 'todo_toggle'
  | 'todo_delete'
  | 'note_list'
  | 'note_search'
  | 'note_add'
  | 'note_update'
  | 'note_delete'
  | 'project_toggles_get'
  | 'project_toggle_set'
  | 'note_get'
  // Working hours & reminders (a Controller that advertised FEATURE_FOCUS; needs FEATURE_DATA too).
  | 'focus_settings_get'
  | 'focus_settings_set'
  // The web Todos pane's AI (host feature `focus_ai`; needs FEATURE_DATA + FEATURE_FOCUS).
  | 'todo_start_ai'
  | 'focus_ai_suggest'
  | 'focus_ai_cancel'

/** Web Push (a Controller that advertised FEATURE_PUSH). */
export type PushAction =
  | 'push_config'
  | 'push_visibility'
  | 'push_subscribe'
  | 'push_unsubscribe'
  | 'push_test'
  | 'push_events_set'

/** PR inbox (a Controller that advertised FEATURE_PR). Owner: T4. */
export type PrAction =
  | 'pr_inbox_list'
  | 'pr_inbox_refresh'
  | 'pr_review_start'
  | 'pr_review_again'
  // Settings (host feature `inbox_settings`).
  | 'pr_inbox_set_poll'
  | 'pr_prompt_get'
  | 'pr_prompt_set'
  // My PRs (host feature `my_prs`).
  | 'my_prs_list'
  | 'my_prs_refresh'

/** A conductor's workers (host feature `conductor_workers`). */
export type ConductorAction = 'conductor_workers_list' | 'conductor_worker_cancel' | 'conductor_set_max_workers'

/** Read-only file viewer (host feature `file_read`). */
export type FileAction = 'read_project_file' | 'run_upload_file' | 'run_tool_result' | 'run_prompt_index'

/** File-system mutations inside the project root (host feature `file_ops`). */
export type FileOpsAction = 'fs_create_file' | 'fs_create_dir' | 'fs_rename' | 'fs_delete'

/** Run lifecycle (a Controller that advertised FEATURE_RUN_ACTIONS). */
export type RunLifecycleAction = 'run_rename' | 'run_set_pinned' | 'run_delete' | 'run_rerun' | 'run_mark_unread'

/** The session menu and Dashboard History (host feature `run_menu`; still
 * under FEATURE_RUN_ACTIONS). */
export type RunMenuAction =
  | 'run_set_protected'
  | 'run_refetch'
  | 'run_log_read'
  | 'run_history_list'
  | 'runs_mark_all_seen'
  | 'runs_mark_unread'
  | 'runs_clear_all'
  /** "Fetch Issue / PR" (host feature `run_fetch`; still under FEATURE_RUN_ACTIONS). */
  | 'run_fetch_repos'
  | 'run_fetch'

/** Power-loss recovery (host feature `run_recovery`; under FEATURE_RUN_ACTIONS). */
export type RecoveryAction = 'interrupted_runs_list' | 'interrupted_runs_resume' | 'interrupted_runs_dismiss'

/** Cross-engine handoff (a Controller that advertised FEATURE_HANDOFF). */
export type HandoffAction = 'handoff_run'

/** Delivery Radar (a Controller that advertised FEATURE_RADAR). Owner: T6. */
export type RadarAction = 'radar_list' | 'radar_refresh' | 'radar_settings_set'

/** GitHub Mentions (a Controller that advertised FEATURE_MENTIONS). Owner: T4. */
export type MentionsAction =
  | 'mentions_list'
  | 'mentions_refresh'
  | 'mention_check_start'
  | 'mention_dismiss'
  // The card menu's other actions (host feature `mention_actions`).
  | 'mention_mark_read'
  | 'mention_set_category'
  | 'mention_mute'
  | 'mention_unmute'
  | 'mention_mutes_list'
  // Settings (host feature `inbox_settings`).
  | 'mentions_set_lookback'
  | 'mentions_set_ai_triage'
  | 'mention_prompt_get'
  | 'mention_prompt_set'

/** Slack Threads (a Controller that advertised FEATURE_SLACK). Owner: T5. */
export type SlackAction =
  | 'slack_threads_list'
  | 'slack_thread_get'
  | 'slack_thread_reply'
  | 'slack_thread_refresh'
  | 'slack_thread_start_session'
  | 'slack_thread_rename'
  | 'slack_thread_set_project'
  | 'slack_thread_retranslate'
  | 'slack_translate_thread'
  | 'slack_thread_add'
  | 'slack_thread_delete'
  | 'slack_reply_translate'
  | 'slack_customers_list'
  | 'slack_customer_mark'
  | 'slack_customer_unmark'
  | 'slack_token_status'
  | 'slack_file_get'

/** Background processes (a Controller that advertised FEATURE_PROCESSES) and,
 * later, the runtime snapshot. Owner: T3. */
export type RuntimeAction = 'list_processes' | 'kill_process' | 'kill_pid' | 'cleanup_leftovers'

/** Linked sessions (host feature `linked_sessions`). */
export type LinkAction =
  | 'linked_runs_list'
  | 'linked_run_unlink'
  | 'item_start_session'
  | 'linked_run_link'
  | 'run_links_list'

/** Project administration (host feature `project_admin`, needs FEATURE_DATA). */
export type ProjectAdminAction =
  | 'project_detect'
  | 'project_add'
  | 'project_remove'
  | 'project_settings_get'
  | 'project_rename'
  | 'project_repo_add'
  | 'project_repo_remove'
  | 'project_worktree_remove'
  | 'project_board_set'
  | 'project_group_set'
  | 'project_conflict_resolve'
  | 'project_tool_perm_set'

/** The Skills & Rules library (host feature {@link FEATURE_SKILLS_RULES}, needs FEATURE_DATA). */
export type LibraryAction =
  | 'library_list'
  | 'library_get'
  | 'library_create'
  | 'library_update'
  | 'library_delete'
  | 'library_apply_all'
  | 'library_reapply'
  | 'library_import'
  | 'library_export'
  | 'skill_file_read'
  | 'skill_file_write'
  | 'skill_file_delete'
  | 'library_group_create'
  | 'library_group_update'
  | 'library_group_delete'
  | 'library_group_reorder'
  | 'library_group_members_get'
  | 'library_group_members_set'
  | 'library_group_apply_all'

/** Every action a Controller command may carry. */
export type CmdAction =
  | CoreAction
  | DataAction
  | PushAction
  | PrAction
  | ConductorAction
  | FileAction
  | FileOpsAction
  | RunLifecycleAction
  | RunMenuAction
  | RecoveryAction
  | HandoffAction
  | RadarAction
  | MentionsAction
  | SlackAction
  | LinkAction
  | RuntimeAction
  | AppSettingsAction
  | SettingsMirrorAction
  | ProjectAdminAction
  | LibraryAction
  | McpAdminAction
  | EnginesStatusAction
  | DeviceSyncAction

/** Pull from another online Devdy desktop (host feature {@link FEATURE_DEVICE_SYNC}, needs
 * FEATURE_DATA and FEATURE_MULTI_RUN). */
export type DeviceSyncAction =
  | 'device_sync_devices'
  | 'device_sync_analyze'
  | 'device_sync_apply'
  | 'device_sync_discard'

/** The MCP servers screen (host feature `mcp_admin`, needs FEATURE_DATA and
 * FEATURE_MULTI_RUN). */
export type McpAdminAction =
  | 'mcp_list'
  | 'mcp_server_create'
  | 'mcp_server_update'
  | 'mcp_server_delete'
  | 'mcp_server_set_enabled'
  | 'mcp_builtin_set_enabled'
  | 'mcp_server_test'

/** Account lists + run-default settings for the web Settings screen
 * (host feature {@link FEATURE_SETTINGS_MIRROR}, needs FEATURE_DATA and
 * FEATURE_MULTI_RUN). */
export type SettingsMirrorAction =
  | 'settings_snapshot'
  | 'settings_set_default_engine'
  | 'settings_set_engine_model'
  | 'settings_set_default_claude_account'
  | 'settings_set_claude_auto_balance'
  | 'settings_set_default_codex_account'
  | 'settings_set_codex_auto_balance'

/** Engine status (host feature {@link FEATURE_ENGINES_STATUS}). Read-only. */
export type EnginesStatusAction = 'engines.status'

/** The desktop settings a browser may edit, the prompt library and the paired
 * devices (host feature {@link FEATURE_APP_SETTINGS}). */
export type AppSettingsAction =
  | 'app_settings_get'
  | 'app_settings_set'
  | 'saved_prompt_add'
  | 'saved_prompt_update'
  | 'saved_prompt_delete'
  | 'saved_prompts_reorder'
  | 'devices_list'

/** A command payload (`kind: "cmd"`) sealed and sent to the Host. */
export interface CmdPayload {
  kind: 'cmd'
  action: CmdAction
  /** Per-send correlation id used for Host delivery acknowledgement. */
  command_id?: string
  /** `start_run` / `send_chat_message` from the offline outbox, and
   * `slack_thread_reply` / `_add` / `_start_session`: a stable id so a re-send
   * after a lost ack is not delivered twice. */
  client_msg_id?: string
  run_id?: string
  request_id?: string
  decision?: RemoteDecision
  /** AskUserQuestion selections; paired with `allow_once` only (BR-016/AC-17). */
  answers?: QuestionAnswers
  text?: string
  project_id?: string
  /** Composer selectors (UI only — the Host forces `default` permission for exec). */
  engine?: string
  model?: string
  permission_mode?: string
  slash_command?: string
  /** `@`-mentioned file paths (backticked into the prompt by the Host). */
  mentions?: string[]
  /** Inline image/file attachments (base64). */
  attachments?: CmdAttachment[]
  /** `start_run` / `send_chat_message`: the user chose to go on past the
   * over-budget warning (host feature `budget_override`). */
  override_budget?: boolean
  /** `run_upload_file`: the attached file's name. */
  file_name?: string
  /** `run_upload_file`: the file's bytes (base64). */
  data_base64?: string
  /** `set_run_meta`: switch the run's managed Claude account. `''` selects the
   * global `~/.claude`; omitted leaves it untouched. */
  claude_account_id?: string
  /** Set on the first frame after a (re)join so the Host keys the OTP gate. */
  auth_mode?: AuthMode
  /**
   * Capability flags advertised on the FIRST (gate) frame. An older Host ignores
   * the field and keeps its pre-negotiation behaviour, so every flag must be a
   * pure opt-in — see {@link CLIENT_FEATURES}.
   */
  client_features?: string[]
  // ---- Data features ({@link FEATURE_DATA}) ----
  /** The todo / note / skill / rule / MCP server a data action targets. */
  item_id?: string
  /** `todo_update` / `note_update`: fields to change (missing = untouched,
   * `null` / `''` clears). */
  patch?: TodoPatchWire | NotePatchWire | ProjectAdminPatchWire
  /** `note_search`: text to look for in titles and contents. */
  query?: string
  /** `note_add`: title. */
  title?: string
  /** `note_add`: Markdown body. */
  content?: string
  /** `todo_add`: local `YYYY-MM-DD` deadline. */
  due_date?: string
  /** `todo_add`: local `HH:MM` on `due_date`. */
  due_time?: string
  /** `todo_add`: Focus priority. */
  priority?: TodoPriority
  /** `todo_add`: estimate in minutes. */
  estimate_min?: number
  /** `todo_add`: the todo's source link (http(s) or a shorthand like
   * `owner/repo#12`; the Host normalises it). */
  source_url?: string
  /** `focus_settings_set`: the settings the phone edits (desktop-only keys are
   * left out); `radar_settings_set`: the radar settings ({@link radarSettingsSetCmd}). */
  settings?: Partial<FocusSettings> | Record<string, unknown>
  /** `project_toggle_set`: which kind of switch. */
  toggle_kind?: ToggleKind
  /** `project_toggle_set`: the new state. */
  enabled?: boolean
  // ---- Web Push ({@link FEATURE_PUSH}) ----
  /** `push_*`: the browser's push endpoint. */
  endpoint?: string
  /** `push_subscribe`: subscription public key (base64url). */
  p256dh?: string
  /** `push_subscribe`: subscription auth secret (base64url). */
  auth?: string
  /** `push_subscribe`: device name shown on the desktop. */
  label?: string
  /** `push_visibility`: whether the controller is on screen. */
  visible?: boolean
  /** `push_subscribe`: sent on the phone's own initiative (a desktop removal
   * stands), not from a tap on "turn on". */
  auto?: boolean
  /** `list_plan_usage`: probe for fresh numbers now (see {@link listPlanUsageCmd}). */
  refresh?: boolean
  /** `push_events_set`: the kinds this device wants. */
  events?: PushEventsWire
  // ---- Delivery Radar ({@link FEATURE_RADAR}) ----
  /** `radar_list`: project ids to fetch snapshots for (omit for all). */
  project_ids?: string[]
  /** `cleanup_leftovers`: the entry ids to stop. */
  item_ids?: string[]
  // ---- Linked sessions (host feature `linked_sessions`) ----
  /** `linked_runs_list` / `linked_run_unlink` / `item_start_session`: what
   * `item_id` names. */
  link_kind?: LinkKindWire
  /** `linked_run_link`: `captured` for a note / todo written from the session. */
  link_source?: 'picker' | 'captured'
  /** `slack_thread_start_session`: create the linked session unstarted (the
   * composer is prefilled here instead). */
  draft?: boolean
  // ---- GitHub Mentions (host feature `mention_actions`) ----
  /** `mention_set_category`: a tab, or `auto` to let Devdy sort it again. */
  category?: 'reply' | 'fyi' | 'done' | 'auto'
  /** `mention_mute` / `mention_unmute`. */
  scope?: 'thread' | 'repo'
  // ---- Inbox settings (host feature `inbox_settings`) ----
  /** `pr_prompt_get` / `pr_prompt_set`. */
  prompt_kind?: 'review' | 'rereview'
  /** `pr_prompt_set` / `mention_prompt_set`: link this saved prompt (else `text`). */
  saved_prompt_id?: string
  /** `pr_inbox_set_poll`: minutes, 0 = off. */
  minutes?: number
  /** `mentions_set_lookback`. */
  days?: number
  /** `slack_customer_mark` / `_unmark`: the Slack user (`item_id` = the thread). */
  user_id?: string
  /** `kill_process`: SIGKILL at once (host feature `process_force`). */
  force?: boolean
  /** `conductor_set_max_workers`: the new worker cap (the Host clamps it). */
  max_workers?: number
  /** `read_project_file` / `fs_create_file` / `fs_create_dir` / `fs_delete`:
   * target path (relative to the project root). */
  path?: string
  /** `fs_rename`: the source path (the current name). */
  from?: string
  /** `fs_rename`: the destination path (the new name). */
  to?: string
  // ---- History paging (host feature `history_paging`) ----
  /** `request_history` / `open_run`: page the log instead of the full tail. */
  history?: HistoryCursor
  // ---- Session menu / History (host feature `run_menu`) ----
  /** `run_history_list`: only runs unread since the user last saw them. */
  unread_only?: boolean
  /** `run_history_list`: the previous page's last row. */
  before_at?: string
  before_id?: string
  /** `run_history_list`: rows wanted (the Host caps it). */
  limit?: number
  /** `runs_mark_unread`: the runs to mark unread again;
   * `interrupted_runs_resume` / `interrupted_runs_dismiss`: the runs to act on. */
  run_ids?: string[]
  /** `run_fetch` of a PR / MR: the issue it resolves (the linked-issue step). */
  linked_issue?: number
  // ---- MCP servers (host feature `mcp_admin`) ----
  /** `mcp_server_create` / `_update` / `_test`: the server's fields. Secret
   * values in it are write-only (never sent back, never persisted here). */
  mcp?: McpCmdWire
  // ---- Device sync (host feature `device_sync`) ----
  /** `device_sync_*`: what to pull / apply. Never a password: the Host uses only the key it
   * remembers (it refuses an unknown field). */
  sync?: DeviceSyncCmdWire
}

/** The `sync` object of a `device_sync_*` command. */
export interface DeviceSyncCmdWire {
  device_id?: string
  alias?: string
  categories?: string[]
  plan_id?: string
  /** Conflict id → `a` (the other machine's copy) / `b` (this machine's). */
  choices?: Record<string, 'a' | 'b'>
}

/** Which window of a run log to replay: `before` pages older, `after` catches
 * up from a cached end (with that page's `log_id`), neither = newest `limit`.
 * `from` (host feature `prompt_index`): a forward page starting there, ending
 * at `until` at the latest. */
export interface HistoryCursor {
  before?: number
  after?: number
  limit?: number
  log_id?: string
  from?: number
  until?: number
}

/** The fields a `todo_update` may change (the Host refuses any other key). */
export interface TodoPatchWire {
  text?: string
  due_date?: string | null
  project_id?: string | null
  // Focus fields ({@link FEATURE_FOCUS}).
  due_time?: string | null
  priority?: TodoPriority
  estimate_min?: number | null
  status?: TodoStatus
  /** RFC3339; null wakes a snoozed todo. */
  snoozed_until?: string | null
  remind_at?: string | null
  /** Minutes the todo really took (BR-11); null clears. */
  actual_min?: number | null
  /** `'ai'` when the estimate came from an AI analysis. */
  estimate_source?: EstimateSource | null
}

/** The fields a `note_update` may change. */
export interface NotePatchWire {
  title?: string
  content?: string
  project_id?: string | null
}

/** `project_toggle_set` kinds; `builtin_mcp` / `builtin_mcp_google` are the app-wide built-in servers. */
export type ToggleKind =
  | 'skill'
  | 'rule'
  | 'mcp'
  | 'builtin_mcp'
  | 'builtin_mcp_google'
  | 'server'
  | 'github_account'
  | 'gitlab_account'
  | 'aws_account'
  | 'azure_account'
  | 'cloudflare_account'

/** Advertise coalesced output batches ({@link OutputBatchKind}). */
export const FEATURE_OUTPUT_BATCH = 'output_batch'

/**
 * Host and client flag: live partial-message text deltas. The Host forwards the
 * open runs' main-thread `text_delta`s as `stream_event`s (a text block's
 * `content_block_start`, then deltas merged per ~80 ms) to a client that
 * advertises it; `applyStreamEvent` grows a streaming entry from them and the
 * complete `assistant` message replaces it in place. Never in history replay.
 * An older Host sends none, and the text arrives whole as before.
 */
export const FEATURE_STREAM_DELTAS = 'stream_deltas'

/**
 * Advertise that this bundle can browse and drive more than the run its link was
 * minted for. Without it the Host stays pinned to that one run — which is what
 * an older bundle, which renders exactly one run, needs.
 */
export const FEATURE_MULTI_RUN = 'multi_run'

/** Advertise the Todo / Note / project-switch screens (`todo_*`, `note_*`,
 * `project_toggle*`). Without it the Host refuses those actions. */
export const FEATURE_DATA = 'data'

/** Advertise Web Push management (`push_*`). Without it the Host refuses them. */
export const FEATURE_PUSH = 'push'

/** Advertise Focus: the working hours & reminders settings (`focus_settings_*`). */
export const FEATURE_FOCUS = 'focus'

/** Advertise the user's own open PRs (`my_prs_*`). */
export const FEATURE_MY_PRS = 'my_prs'

/** Advertise the PR inbox and starting reviews (`pr_*`). */
export const FEATURE_PR = 'pr'

/** Advertise run lifecycle actions: rename, pin, delete, rerun, mark-unread. */
export const FEATURE_RUN_ACTIONS = 'run_actions'

/** Advertise cross-engine handoff (`handoff_run`). */
export const FEATURE_HANDOFF = 'handoff'

/** Advertise Delivery Radar snapshots (`radar_list`). */
export const FEATURE_RADAR = 'radar'

/** Advertise GitHub Mentions (`mentions_*`, `mention_*`). */
export const FEATURE_MENTIONS = 'mentions'

/** Advertise Slack Threads (`slack_thread*`). */
export const FEATURE_SLACK = 'slack_threads'

/** Advertise the compact dashboard (running sessions + quota). The Host only
 * exposes the tab when this is present; no new actions are needed. */
export const FEATURE_DASHBOARD = 'dashboard'

/** Host feature: `run_list.workers` (the live conductor workers, with
 * `conductor_run_id`) and `RunInfo.role` — the Dashboard's session tree.
 * Without it the Dashboard keeps the flat list. */
export const FEATURE_RUN_LIST_WORKERS = 'run_list_workers'

/** Host feature: `process_list.run_metrics` (each live run's CPU, RAM and
 * context use) — the Dashboard rows' context gauge. Without it the rows keep
 * no gauge. */
export const FEATURE_RUN_METRICS = 'run_metrics'

/** Advertise background-process management (`list_processes`, `kill_process`). */
export const FEATURE_PROCESSES = 'processes'

/** Host only: the Slack thread actions beyond read / reply / refresh —
 * rename, set project, translate again, add by link, start a session. */
export const FEATURE_SLACK_ACTIONS = 'slack_actions'

/** Host only: the richer process list with `kill_pid` and `cleanup_leftovers`. */
export const FEATURE_PROCESSES_V2 = 'processes_v2'

/** Host only: the sessions linked to a Slack thread / note / todo
 * (`linked_runs_list`, `linked_run_unlink`, `item_start_session`, a draft
 * `slack_thread_start_session`) and `client_msg_id` on `todo_add` / `note_add`. */
export const FEATURE_LINKED_SESSIONS = 'linked_sessions'

/** Host only: the mention card menu's other actions — mark read, move to a
 * tab, mute thread / repo — and the muted list with unmute. */
export const FEATURE_MENTION_ACTIONS = 'mention_actions'

/** Host only: `pr_inbox.reviewed_elsewhere` (PRs already reviewed with
 * another account), for the "hide reviewed elsewhere" switch. */
export const FEATURE_PR_REVIEWED_ELSEWHERE = 'pr_reviewed_elsewhere'

/** Host only: the inbox settings of Filter & display (PR background check,
 * review prompts, mentions lookback / AI sorting / check prompt), the account
 * list and the mention cards' times. */
export const FEATURE_INBOX_SETTINGS = 'inbox_settings'

/** Host only: the Slack window's remaining parity — `slack_threads_list` with
 * a `query`, `slack_thread_delete`, `slack_reply_translate`, the customer
 * actions, `slack_token_status`, and the richer thread fields. */
export const FEATURE_SLACK_PARITY = 'slack_parity'

/** Host only: `slack_file_get` (a downloaded Slack image, size-limited). */
export const FEATURE_SLACK_FILES = 'slack_files'

/** Host only: the Slack thread actions also take Discord threads (read-only). */
export const FEATURE_DISCORD_THREADS = 'discord_threads'

/** Host only: Slack workspaces of their own (settings snapshot `slack_accounts`),
 * the auto-translate settings and `slack_translate_thread`. */
export const FEATURE_SLACK_ACCOUNTS = 'slack_accounts'

/** Client flag: push the Slack list / open thread / job progress live. */
export const FEATURE_SLACK_LIVE = 'slack_live'

/** Host only: the web Notes / Todos extras — `run_id` on `todo_add` /
 * `note_add` (a `captured` link) and a project-scoped `read_project_file`
 * (`project_id` without `run_id`) for a note / todo's relative links. */
export const FEATURE_ITEMS_V2 = 'items_v2'

/** Host only: the web Todos AI — `todo_start_ai` (🚀 Start with AI) and
 * `focus_ai_suggest` / `focus_ai_cancel` (✨ Suggest, answered by a
 * {@link FocusAiResultKind}). Focus actions: needs FEATURE_DATA + FEATURE_FOCUS. */
export const FEATURE_FOCUS_AI = 'focus_ai'
/** Host only: `radar_refresh`, `radar_settings_set` and the radar frame's
 * `boards` (still under the client's {@link FEATURE_RADAR}). */
export const FEATURE_RADAR_ACTIONS = 'radar_actions'

/** Host only: `kill_process` takes `force` (the desktop's Force kill). */
export const FEATURE_PROCESS_FORCE = 'process_force'

/** Host only: the desktop's session menu and Dashboard History — protect,
 * refetch the issue / PR, the run's log, the paged History with mark all read
 * (+ Undo), Clear all, `RunInfo.web_url`, a `count` on the cleanup ack and the
 * activity chart (`process_list.activity`). The actions need `run_actions`. */
export const FEATURE_RUN_MENU = 'run_menu'

/** Host only: the session rail's "Fetch Issue / PR" — `run_fetch_repos`
 * ({@link FetchReposKind}) and `run_fetch` (acked with the new run). The
 * actions need `run_actions`. */
export const FEATURE_RUN_FETCH = 'run_fetch'

/** Host only: power-loss recovery — `interrupted_runs_list`
 * ({@link InterruptedRunsKind}, also pushed live), `interrupted_runs_resume`
 * ({@link InterruptedResumedKind}, ack `count` = resumed) and
 * `interrupted_runs_dismiss` (ack `count` = dismissed). Need `run_actions`. */
export const FEATURE_RUN_RECOVERY = 'run_recovery'

/** Host only: the desktop settings a browser may edit (`app_settings_*`), the
 * saved prompt library (`saved_prompt_*`) and the paired devices (`devices_list`). */
export const FEATURE_APP_SETTINGS = 'app_settings'

/** Host only (needs FEATURE_DATA): the Skills and Rules screens — the library
 * of both kinds, a skill's extra files, import / export and the groups. */
export const FEATURE_SKILLS_RULES = 'skills_rules'

/** Host only: runs use the desktop Settings for engine/model/account; the web
 * shows a model-pin picker (`set_run_model_pin`) instead of full selectors. */
export const FEATURE_SETTINGS_DRIVEN_RUNS = 'settings_driven_runs'

/** Host supports changing engine before the first message (`set_run_engine`).
 * Without this flag the engine segmented control stays disabled. */
export const FEATURE_PRE_START_ENGINE = 'pre_start_engine'

/** Host includes `file_git_status` in `project_file_list` responses. */
export const FEATURE_FILE_GIT_STATUS = 'file_git_status'

/** Host accepts `fs_create_file`, `fs_create_dir`, `fs_rename`, `fs_delete`
 * (project-scoped by `project_id`). Ack error reasons: `path_outside_project`,
 * `exists`, `not_found`, `io_error`. */
export const FEATURE_FILE_OPS = 'file_ops'

/** Host serves `settings_snapshot` and the four settings write actions
 * (set_default_engine, set_engine_model, set_default_claude_account,
 * set_claude_auto_balance). */
export const FEATURE_SETTINGS_MIRROR = 'settings_mirror'

/** Host serves `engines.status` (read-only): engine states + disk usage.
 * Install / gc / uninstall remain desktop-only. */
export const FEATURE_ENGINES_STATUS = 'engines_status'

/** Host supports Codex accounts list + set-default from the web; login / delete
 * / rename remain desktop-only. */
export const FEATURE_CODEX_ACCOUNTS = 'codex_accounts'

/** Host lets a browser make it pull from another online Devdy desktop (list, analyze with the
 * remembered key, review conflicts, apply, discard). Web categories only; project matching,
 * history / undo and re-logins stay on the desktop. */
export const FEATURE_DEVICE_SYNC = 'device_sync'

/** What a Host can advertise in `session_token.host_features`. An older Host
 * sends none: the Controller then hides what it would only be refused. */
export type HostFeature =
  | 'prewarm'
  | 'stream_deltas'
  | 'data'
  | 'inbox'
  | 'remember'
  | 'push'
  | 'focus'
  | 'pr'
  | 'seen'
  | 'conductor_workers'
  | 'file_read'
  | 'history_paging'
  | 'run_actions'
  | 'attention'
  | 'handoff'
  | 'radar'
  | 'mentions'
  | 'slack_threads'
  | 'dashboard'
  | 'processes'
  | 'slack_actions'
  | 'processes_v2'
  | 'linked_sessions'
  | 'mention_actions'
  | 'pr_reviewed_elsewhere'
  | 'inbox_settings'
  | 'slack_parity'
  | 'slack_files'
  | 'discord_threads'
  | 'slack_accounts'
  | 'items_v2'
  | 'focus_ai'
  | 'run_menu'
  | 'radar_actions'
  | 'process_force'
  | 'app_settings'
  | 'budget_override'
  | 'run_links'
  | 'file_upload'
  | 'tool_result'
  | 'project_admin'
  | 'run_fetch'
  | 'skills_rules'
  | 'mcp_admin'
  | 'run_list_workers'
  | 'run_metrics'
  | 'prompt_index'
  | 'settings_driven_runs'
  | 'pre_start_engine'
  | 'file_git_status'
  | 'file_ops'
  | 'settings_mirror'
  | 'engines_status'
  | 'codex_accounts'
  | 'my_prs'
  | 'run_recovery'
  | 'device_sync'

function asAccountInfo(a: unknown): SettingsAccountInfo | null {
  if (!a || typeof a !== 'object') return null
  const r = a as Record<string, unknown>
  if (typeof r.id !== 'string' || typeof r.label !== 'string') return null
  return {
    id: r.id,
    label: r.label,
    detail: typeof r.detail === 'string' ? r.detail : null,
    is_default: r.is_default === true,
  }
}

function asClaudeAccountInfo(a: unknown): SettingsClaudeAccountInfo | null {
  if (!a || typeof a !== 'object') return null
  const r = a as Record<string, unknown>
  if (typeof r.id !== 'string' || typeof r.label !== 'string') return null
  return {
    id: r.id,
    label: r.label,
    is_default: r.is_default === true,
    usage_pct: typeof r.usage_pct === 'number' ? r.usage_pct : null,
  }
}

function asCountSummary(v: unknown): SettingsCountSummary {
  if (!v || typeof v !== 'object') return { count: 0 }
  const r = v as Record<string, unknown>
  return { count: typeof r.count === 'number' ? r.count : 0 }
}

function asCodexAccountInfo(a: unknown): SettingsCodexAccountInfo | null {
  if (!a || typeof a !== 'object') return null
  const r = a as Record<string, unknown>
  if (typeof r.id !== 'string' || typeof r.label !== 'string') return null
  return {
    id: r.id,
    label: r.label,
    is_default: r.is_default === true,
    usage_pct: typeof r.usage_pct === 'number' ? r.usage_pct : null,
    status: typeof r.status === 'string' ? r.status : 'unknown',
    email: typeof r.email === 'string' ? r.email : null,
    plan: typeof r.plan_type === 'string' ? r.plan_type : null,
  }
}

function asSlackAccount(a: unknown): SlackAccount | null {
  if (!a || typeof a !== 'object') return null
  const r = a as Record<string, unknown>
  if (typeof r.id !== 'string') return null
  return {
    id: r.id,
    teamName: optStr(r.team_name),
    host: optStr(r.host),
    userName: optStr(r.user_name),
    isBot: typeof r.is_bot === 'boolean' ? r.is_bot : null,
    verified: r.verified === true,
    missingScopes: Array.isArray(r.missing_scopes)
      ? r.missing_scopes.filter((s): s is string => typeof s === 'string')
      : null,
  }
}

function parseSettingsSnapshot(o: Record<string, unknown>): SettingsSnapshotKind | null {
  const accounts = (arr: unknown): SettingsAccountInfo[] =>
    Array.isArray(arr) ? (arr as unknown[]).flatMap((a) => (asAccountInfo(a) ? [asAccountInfo(a)!] : [])) : []
  const claudeAccounts = (arr: unknown): SettingsClaudeAccountInfo[] =>
    Array.isArray(arr)
      ? (arr as unknown[]).flatMap((a) => (asClaudeAccountInfo(a) ? [asClaudeAccountInfo(a)!] : []))
      : []
  const codexAccounts = (arr: unknown): SettingsCodexAccountInfo[] =>
    Array.isArray(arr)
      ? (arr as unknown[]).flatMap((a) => (asCodexAccountInfo(a) ? [asCodexAccountInfo(a)!] : []))
      : []
  return {
    kind: 'settings_snapshot',
    github_accounts: accounts(o.github_accounts),
    gitlab_accounts: accounts(o.gitlab_accounts),
    aws_accounts: accounts(o.aws_accounts),
    azure_accounts: accounts(o.azure_accounts),
    cloudflare_accounts: accounts(o.cloudflare_accounts),
    google_accounts: accounts(o.google_accounts),
    claude_accounts: claudeAccounts(o.claude_accounts),
    claude_auto_balance: o.claude_auto_balance === true,
    codex_accounts: codexAccounts(o.codex_accounts),
    codex_auto_balance: o.codex_auto_balance === true,
    default_engine: typeof o.default_engine === 'string' ? o.default_engine : 'claude',
    claude_model: typeof o.claude_model === 'string' ? o.claude_model : '',
    codex_model: typeof o.codex_model === 'string' ? o.codex_model : '',
    inbox: { enabled: !!o.inbox && typeof o.inbox === 'object' && (o.inbox as Record<string, unknown>).enabled === true },
    slack_customers: asCountSummary(o.slack_customers),
    slack_accounts: Array.isArray(o.slack_accounts)
      ? o.slack_accounts.flatMap((a) => asSlackAccount(a) ?? [])
      : null,
  }
}

function parseEnginesStatus(o: Record<string, unknown>): EnginesStatusKind {
  const ENGINE_STATES = new Set(['checking', 'ok', 'missing', 'outdated', 'installing', 'broken', 'error'])
  const PHASES = new Set(['downloading', 'verifying', 'extracting', 'finalizing'])

  const asEngine = (v: unknown): EngineStatusWire | null => {
    if (!v || typeof v !== 'object') return null
    const r = v as Record<string, unknown>
    if (typeof r.engine !== 'string' || typeof r.requiredVersion !== 'string') return null
    const state = typeof r.state === 'string' && ENGINE_STATES.has(r.state) ? (r.state as EngineStatusWire['state']) : 'error'
    let progress: EngineStatusWire['progress'] = null
    if (r.progress && typeof r.progress === 'object') {
      const p = r.progress as Record<string, unknown>
      if (typeof p.engine === 'string' && typeof p.version === 'string' && typeof p.phase === 'string' && PHASES.has(p.phase)) {
        progress = {
          engine: p.engine,
          version: p.version,
          phase: p.phase as 'downloading' | 'verifying' | 'extracting' | 'finalizing',
          downloadedBytes: typeof p.downloadedBytes === 'number' ? p.downloadedBytes : 0,
          totalBytes: typeof p.totalBytes === 'number' ? p.totalBytes : null,
        }
      }
    }
    return {
      engine: r.engine,
      requiredVersion: r.requiredVersion,
      installedVersion: typeof r.installedVersion === 'string' ? r.installedVersion : null,
      state,
      progress,
      error: typeof r.error === 'string' ? r.error : null,
    }
  }

  const asDisk = (v: unknown): EngineDiskWire | null => {
    if (!v || typeof v !== 'object') return null
    const r = v as Record<string, unknown>
    if (typeof r.engine !== 'string') return null
    return {
      engine: r.engine,
      inUseBytes: typeof r.inUseBytes === 'number' ? r.inUseBytes : 0,
      oldBytes: typeof r.oldBytes === 'number' ? r.oldBytes : 0,
    }
  }

  return {
    kind: 'engines_status',
    engines: Array.isArray(o.engines) ? (o.engines as unknown[]).flatMap((e) => { const r = asEngine(e); return r ? [r] : [] }) : [],
    disk: Array.isArray(o.disk) ? (o.disk as unknown[]).flatMap((d) => { const r = asDisk(d); return r ? [r] : [] }) : [],
  }
}

/** Whether the Host advertised `feature`. */
export function hostHas(features: readonly string[] | null | undefined, feature: HostFeature): boolean {
  return !!features && features.includes(feature)
}

/** Everything this controller bundle understands, sent on the gate frame. */
export const CLIENT_FEATURES: string[] = [
  FEATURE_OUTPUT_BATCH,
  FEATURE_MULTI_RUN,
  FEATURE_DATA,
  FEATURE_PUSH,
  FEATURE_FOCUS,
  FEATURE_PR,
  FEATURE_RUN_ACTIONS,
  FEATURE_HANDOFF,
  FEATURE_RADAR,
  FEATURE_MENTIONS,
  FEATURE_SLACK,
  FEATURE_DASHBOARD,
  FEATURE_PROCESSES,
  FEATURE_SLACK_LIVE,
  FEATURE_STREAM_DELTAS,
]

/**
 * `respond_permission` — only `allow_once`/`deny_once` (BR-016). For
 * `AskUserQuestion` pass `answers` alongside `allow_once`; the answers ride the
 * same once-only decision and never unlock allow_always/deny_always.
 */
export function respondPermissionCmd(
  runId: string,
  requestId: string,
  decision: RemoteDecision,
  answers?: QuestionAnswers,
): CmdPayload {
  const cmd: CmdPayload = {
    kind: 'cmd',
    action: 'respond_permission',
    run_id: runId,
    request_id: requestId,
    decision,
  }
  if (answers) cmd.answers = answers
  return cmd
}

/** `cancel_run`. */
export function cancelRunCmd(runId: string): CmdPayload {
  return { kind: 'cmd', action: 'cancel_run', run_id: runId }
}

/** `conductor_workers_list`: a conductor's workers, kept live afterwards. */
export function conductorWorkersListCmd(conductorRunId: string): CmdPayload {
  return { kind: 'cmd', action: 'conductor_workers_list', run_id: conductorRunId }
}

/** `conductor_worker_cancel`: stop one of the conductor's workers. */
export function conductorWorkerCancelCmd(conductorRunId: string, workerRunId: string): CmdPayload {
  return { kind: 'cmd', action: 'conductor_worker_cancel', run_id: conductorRunId, item_id: workerRunId }
}

/** `conductor_set_max_workers`: change the conductor's worker cap. */
export function conductorSetMaxWorkersCmd(conductorRunId: string, maxWorkers: number): CmdPayload {
  return { kind: 'cmd', action: 'conductor_set_max_workers', run_id: conductorRunId, max_workers: maxWorkers }
}

/** `request_history` (FR-005). */
export function requestHistoryCmd(runId: string, history?: HistoryCursor | null): CmdPayload {
  return { kind: 'cmd', action: 'request_history', run_id: runId, ...(history ? { history } : {}) }
}

/** `list_runs` — refresh the run browser. */
export function listRunsCmd(): CmdPayload {
  return { kind: 'cmd', action: 'list_runs' }
}

/** `list_pending` — the Host re-sends every open prompt as `permission_request`
 * frames, then acks (so prompts it did not re-send are stale). */
export function listPendingCmd(): CmdPayload {
  return { kind: 'cmd', action: 'list_pending' }
}

/** `list_projects` — refresh the project groupings in the run browser. */
export function listProjectsCmd(): CmdPayload {
  return { kind: 'cmd', action: 'list_projects' }
}

/**
 * `open_run` — start streaming a run's transcript and pull everything the
 * composer needs for it (history, meta, usage, files) in one round trip.
 */
export function openRunCmd(runId: string, history?: HistoryCursor | null): CmdPayload {
  return { kind: 'cmd', action: 'open_run', run_id: runId, ...(history ? { history } : {}) }
}

/**
 * `close_run` — stop streaming a run's transcript. Its permission requests and
 * status changes still arrive, so closing never hides something needing an
 * answer; it only saves bandwidth.
 */
export function closeRunCmd(runId: string): CmdPayload {
  return { kind: 'cmd', action: 'close_run', run_id: runId }
}

/** `list_slash_commands` — refresh the composer's slash palette. */
export function listSlashCommandsCmd(): CmdPayload {
  return { kind: 'cmd', action: 'list_slash_commands' }
}

/** `list_saved_prompts` — refresh the composer's saved prompt picker. An older
 * Host refuses the unknown action and the picker simply stays hidden. */
export function listSavedPromptsCmd(): CmdPayload {
  return { kind: 'cmd', action: 'list_saved_prompts' }
}

/** `list_plan_usage` — refresh the subscription usage badges (Claude + Codex).
 * `refresh`: the user asked (Refresh button) — the Host probes even when its
 * numbers are not stale yet (still rate-limited). */
export function listPlanUsageCmd(refresh = false): CmdPayload {
  return refresh ? { kind: 'cmd', action: 'list_plan_usage', refresh: true } : { kind: 'cmd', action: 'list_plan_usage' }
}

/** `list_engine_models` — refresh the composer's engine/model selectors. */
export function listEngineModelsCmd(): CmdPayload {
  return { kind: 'cmd', action: 'list_engine_models' }
}

/** `list_project_files` — refresh the `@`-mention file list for a run. */
export function listProjectFilesCmd(runId: string): CmdPayload {
  return { kind: 'cmd', action: 'list_project_files', run_id: runId }
}

/** Open one file of a run (host feature `file_read`); answered by a
 * `project_file` payload carrying the same `request_id`. */
export function readProjectFileCmd(runId: string, path: string, requestId: string): CmdPayload {
  return { kind: 'cmd', action: 'read_project_file', run_id: runId, path, request_id: requestId }
}

/** `read_project_file` confined to a project's root, no run (a note / todo's
 * relative link; host feature `items_v2`). */
export function readItemFileCmd(projectId: string, path: string, requestId: string): CmdPayload {
  return { kind: 'cmd', action: 'read_project_file', project_id: projectId, path, request_id: requestId }
}

/** A stable `client_msg_id` on an `fs_*` command: a re-send after a lost ack
 * is applied once (the Host acks it as `duplicate_request`); the Host claims
 * it since `file_ops` shipped, so no separate feature flag. */
function withFsClaim(cmd: CmdPayload, clientMsgId?: string): CmdPayload {
  if (clientMsgId) cmd.client_msg_id = clientMsgId
  return cmd
}

/** `fs_create_file` — create an empty file at `path` inside the project root
 * (host feature `file_ops`). Acked with `CommandAckKind`; on failure `reason`
 * is one of `path_outside_project`, `exists`, `not_found` (no parent),
 * `io_error`. */
export function fsCreateFileCmd(projectId: string, path: string, clientMsgId?: string): CmdPayload {
  return withFsClaim({ kind: 'cmd', action: 'fs_create_file', project_id: projectId, path }, clientMsgId)
}

/** `fs_create_dir` — create a directory at `path` inside the project root
 * (host feature `file_ops`). Same error codes as {@link fsCreateFileCmd}. */
export function fsCreateDirCmd(projectId: string, path: string, clientMsgId?: string): CmdPayload {
  return withFsClaim({ kind: 'cmd', action: 'fs_create_dir', project_id: projectId, path }, clientMsgId)
}

/** `fs_rename` — move / rename a file or directory inside the project root
 * (host feature `file_ops`). `from` is the current path, `to` the new path
 * (a case-only rename is allowed). Additional error code: `not_found` when
 * `from` is gone. A symlink is moved itself, never its target. */
export function fsRenameCmd(projectId: string, from: string, to: string, clientMsgId?: string): CmdPayload {
  return withFsClaim({ kind: 'cmd', action: 'fs_rename', project_id: projectId, from, to }, clientMsgId)
}

/** `fs_delete` — move a file or directory tree at `path` inside the project
 * root to the system Trash (a symlink itself, never its target; host feature
 * `file_ops`). Error code `not_found` or `io_error`. */
export function fsDeleteCmd(projectId: string, path: string, clientMsgId?: string): CmdPayload {
  return withFsClaim({ kind: 'cmd', action: 'fs_delete', project_id: projectId, path }, clientMsgId)
}

/**
 * Push the controller's engine/model/permission-mode selection to the Host so
 * the desktop composer + the shared store mirror it (realtime, both ways). Blank
 * fields are omitted so a partial change never clobbers the others.
 */
export function setRunMetaCmd(
  runId: string,
  sel: {
    permissionMode?: string
  },
): CmdPayload {
  const cmd: CmdPayload = { kind: 'cmd', action: 'set_run_meta', run_id: runId }
  if (sel.permissionMode !== undefined) cmd.permission_mode = sel.permissionMode
  return cmd
}

/** Pin (or unpin) the model for `runId`. Pass `null` / `''` to unpin. The Host
 * answers with an ack; a refused ack carries reason `model_rejected`. */
export function setRunModelPinCmd(runId: string, model: string | null): CmdPayload {
  const cmd: CmdPayload = { kind: 'cmd', action: 'set_run_model_pin', run_id: runId }
  cmd.model = model ?? ''
  return cmd
}

/** Set (or reset) the engine for `runId` before its first message. Pass `null`
 * to follow the Settings default. The Host answers with an ack; a refused ack
 * carries reason `engine_locked` (run already started) or `invalid_engine`. */
export function setRunEngineCmd(runId: string, engine: string | null): CmdPayload {
  const cmd: CmdPayload = { kind: 'cmd', action: 'set_run_engine', run_id: runId }
  if (engine !== null) cmd.engine = engine
  return cmd
}

/** One turn's worth of composer input. */
export interface TurnInput {
  text?: string
  permissionMode?: string
  slashCommand?: string
  mentions?: string[]
  attachments?: CmdAttachment[]
  /** Go on past the over-budget warning (host feature `budget_override`). */
  overrideBudget?: boolean
}

/**
 * Build the command for sending one composer turn to the bound run. A running
 * run takes a follow-up (`send_chat_message`); an idle/finished run is
 * (re)started (`start_run`) — mirrors the desktop running-vs-start decision.
 * Never carries an honored permission mode: the Host forces `default` for exec
 * (CON-05/BR-011); `permission_mode` rides along for the Host's UI/audit only.
 */
export function sendTurnCmd(runId: string, input: TurnInput, running: boolean): CmdPayload {
  return withTurn(
    { kind: 'cmd', action: running ? 'send_chat_message' : 'start_run', run_id: runId },
    input,
  )
}

/**
 * Build the command that creates a new session in `projectId` and starts it
 * with this first turn. The Host answers with the new run's id in its ack.
 */
export function newSessionCmd(projectId: string, input: TurnInput): CmdPayload {
  return withTurn({ kind: 'cmd', action: 'start_run', project_id: projectId }, input)
}

function withTurn(cmd: CmdPayload, input: TurnInput): CmdPayload {
  if (input.text) cmd.text = input.text
  if (input.permissionMode) cmd.permission_mode = input.permissionMode
  if (input.slashCommand) cmd.slash_command = input.slashCommand
  if (input.mentions && input.mentions.length) cmd.mentions = input.mentions
  if (input.attachments && input.attachments.length) cmd.attachments = input.attachments
  if (input.overrideBudget) cmd.override_budget = true
  return cmd
}

// ══ region: data commands ═══════════════════════════════════════════════════
// Data commands ({@link FEATURE_DATA}).

/** `todo_list` — every todo, answered with a {@link TodoListKind}. */
export function todoListCmd(): CmdPayload {
  return { kind: 'cmd', action: 'todo_list' }
}

/** `todo_add` — a new todo; the Host pushes the fresh list. The Focus fields
 * are only sent when set (an older Host ignores them). */
export function todoAddCmd(input: {
  text: string
  projectId?: string | null
  dueDate?: string | null
  dueTime?: string | null
  priority?: TodoPriority | null
  estimateMin?: number | null
  sourceUrl?: string | null
  /** A stable id so a re-send after a lost ack adds it once (host feature
   * `linked_sessions`; an older Host ignores it). */
  clientMsgId?: string
  /** The session it was captured from: a `captured` link (host feature
   * `items_v2`; only with the run's own project). */
  runId?: string | null
}): CmdPayload {
  const cmd: CmdPayload = { kind: 'cmd', action: 'todo_add', text: input.text }
  if (input.clientMsgId) cmd.client_msg_id = input.clientMsgId
  if (input.runId && input.projectId) cmd.run_id = input.runId
  if (input.projectId) cmd.project_id = input.projectId
  if (input.dueDate) cmd.due_date = input.dueDate
  if (input.dueDate && input.dueTime) cmd.due_time = input.dueTime
  if (input.priority && input.priority !== 2) cmd.priority = input.priority
  if (input.estimateMin) cmd.estimate_min = input.estimateMin
  if (input.sourceUrl?.trim()) cmd.source_url = input.sourceUrl.trim()
  return cmd
}

/** `todo_start_ai` — a session working on the todo; the ack names the run.
 * `clientMsgId` makes a re-send after a lost ack start it once. */
export function todoStartAiCmd(todoId: string, clientMsgId: string): CmdPayload {
  return { kind: 'cmd', action: 'todo_start_ai', item_id: todoId, client_msg_id: clientMsgId }
}

/** `focus_ai_suggest` — answered later by a {@link FocusAiResultKind}. */
export function focusAiSuggestCmd(input: {
  requestId: string
  sourceUrl: string
  projectId?: string | null
  title?: string | null
}): CmdPayload {
  const cmd: CmdPayload = {
    kind: 'cmd',
    action: 'focus_ai_suggest',
    request_id: input.requestId,
    source_url: input.sourceUrl.trim(),
  }
  if (input.projectId) cmd.project_id = input.projectId
  if (input.title?.trim()) cmd.title = input.title.trim()
  return cmd
}

/** `focus_ai_cancel` — stop this Controller's own request. */
export function focusAiCancelCmd(requestId: string): CmdPayload {
  return { kind: 'cmd', action: 'focus_ai_cancel', request_id: requestId }
}

/** `focus_settings_get` — answered with a {@link FocusSettingsKind}. */
export function focusSettingsGetCmd(): CmdPayload {
  return { kind: 'cmd', action: 'focus_settings_get' }
}

/** `focus_settings_set` — save (Host validates); answered with the normalised settings. */
export function focusSettingsSetCmd(settings: Partial<FocusSettings>): CmdPayload {
  return { kind: 'cmd', action: 'focus_settings_set', settings }
}

/** `todo_update` — change title / note (`text`), deadline or project. */
export function todoUpdateCmd(id: string, patch: TodoPatchWire): CmdPayload {
  return { kind: 'cmd', action: 'todo_update', item_id: id, patch }
}

/** `todo_toggle` — flip done. */
export function todoToggleCmd(id: string): CmdPayload {
  return { kind: 'cmd', action: 'todo_toggle', item_id: id }
}

/** `todo_delete`. */
export function todoDeleteCmd(id: string): CmdPayload {
  return { kind: 'cmd', action: 'todo_delete', item_id: id }
}

/** `note_list` / `note_search` — a blank query lists; answered with a {@link NoteListKind}. */
export function noteListCmd(projectId: string | null, query = ''): CmdPayload {
  const q = query.trim()
  const cmd: CmdPayload = { kind: 'cmd', action: q ? 'note_search' : 'note_list' }
  if (projectId) cmd.project_id = projectId
  if (q) cmd.query = q
  return cmd
}

/** `note_get` — one full note, answered with a {@link NoteKind}. */
export function noteGetCmd(id: string): CmdPayload {
  return { kind: 'cmd', action: 'note_get', item_id: id }
}

/** `note_add` — the Host does not push; re-list after the ack. */
export function noteAddCmd(input: {
  title: string
  content: string
  projectId?: string | null
  /** See {@link todoAddCmd}. */
  clientMsgId?: string
  /** See {@link todoAddCmd}. */
  runId?: string | null
}): CmdPayload {
  const cmd: CmdPayload = { kind: 'cmd', action: 'note_add', title: input.title, content: input.content }
  if (input.clientMsgId) cmd.client_msg_id = input.clientMsgId
  if (input.runId && input.projectId) cmd.run_id = input.runId
  if (input.projectId) cmd.project_id = input.projectId
  return cmd
}

/** `note_update` — change title, content or project. */
export function noteUpdateCmd(id: string, patch: NotePatchWire): CmdPayload {
  return { kind: 'cmd', action: 'note_update', item_id: id, patch }
}

/** `note_delete`. */
export function noteDeleteCmd(id: string): CmdPayload {
  return { kind: 'cmd', action: 'note_delete', item_id: id }
}

/** `project_toggles_get` — answered with a {@link ProjectTogglesKind}. */
export function projectTogglesGetCmd(projectId: string): CmdPayload {
  return { kind: 'cmd', action: 'project_toggles_get', project_id: projectId }
}

/** `project_toggle_set` — flip one switch; the Host pushes the real state back.
 * `itemId` is ignored for built-in server toggles. */
export function projectToggleSetCmd(
  projectId: string,
  toggleKind: ToggleKind,
  itemId: string | null,
  enabled: boolean,
): CmdPayload {
  const cmd: CmdPayload = {
    kind: 'cmd',
    action: 'project_toggle_set',
    project_id: projectId,
    toggle_kind: toggleKind,
    enabled,
  }
  if (itemId && toggleKind !== 'builtin_mcp' && toggleKind !== 'builtin_mcp_google') cmd.item_id = itemId
  return cmd
}

/** `run_seen` — this device showed a run's result (it finished on screen);
 * clears its unread dot on every device. Host feature `seen`. */
export function runSeenCmd(runId: string): CmdPayload {
  return { kind: 'cmd', action: 'run_seen', run_id: runId }
}

/** Start a finished run's process while its follow-up is typed (host feature
 * `prewarm`): `permissionMode` is what the turn will resume with. The Host
 * decides whether to; the ack says nothing about it. */
export function prewarmRunCmd(runId: string, permissionMode?: string | null): CmdPayload {
  const cmd: CmdPayload = { kind: 'cmd', action: 'prewarm_run', run_id: runId }
  if (permissionMode) cmd.permission_mode = permissionMode
  return cmd
}

/** Let go of a run's prewarmed process (the draft was cleared or left). */
export function releasePrewarmCmd(runId: string): CmdPayload {
  return { kind: 'cmd', action: 'release_prewarm', run_id: runId }
}

// ══ region: pr inbox commands (T4) ══════════════════════════════════════════
// PR inbox commands ({@link FEATURE_PR}).

/** `pr_inbox_list` — the Host's cached inbox ({@link PrInboxKind}), re-fetched
 * behind it when stale. */
export function prInboxListCmd(): CmdPayload {
  return { kind: 'cmd', action: 'pr_inbox_list' }
}

/** `pr_inbox_refresh` — fetch from GitHub now; the result is pushed. */
export function prInboxRefreshCmd(): CmdPayload {
  return { kind: 'cmd', action: 'pr_inbox_refresh' }
}

/** `pr_review_start` — review the PR in a new session (or get its existing
 * one); the ack carries the run id. */
export function prReviewStartCmd(key: string): CmdPayload {
  return { kind: 'cmd', action: 'pr_review_start', item_id: key }
}

/** `pr_review_again` — re-fetch the PR and continue its finished review
 * session with the re-review prompt; the ack carries the run id. */
export function prReviewAgainCmd(key: string): CmdPayload {
  return { kind: 'cmd', action: 'pr_review_again', item_id: key }
}

/** `pr_inbox_set_poll` — the background check interval (0 = off); a fresh
 * `pr_inbox` carrying it follows. */
export function prInboxSetPollCmd(minutes: number): CmdPayload {
  return { kind: 'cmd', action: 'pr_inbox_set_poll', minutes }
}

/** `pr_prompt_get` — answered with an {@link InboxPromptKind}. */
export function prPromptGetCmd(kind: 'review' | 'rereview'): CmdPayload {
  return { kind: 'cmd', action: 'pr_prompt_get', prompt_kind: kind }
}

/** `pr_prompt_set` — link a saved prompt, or store the custom text (blank =
 * the default); the saved state is pushed back. */
export function prPromptSetCmd(kind: 'review' | 'rereview', choice: InboxPromptChoice): CmdPayload {
  return { kind: 'cmd', action: 'pr_prompt_set', prompt_kind: kind, ...promptChoiceFields(choice) }
}

/** What a prompt editor saves: a saved prompt's id, or custom text. */
export type InboxPromptChoice = { savedPromptId: string } | { text: string }

function promptChoiceFields(choice: InboxPromptChoice): Pick<CmdPayload, 'saved_prompt_id' | 'text'> {
  return 'savedPromptId' in choice ? { saved_prompt_id: choice.savedPromptId } : { text: choice.text }
}

// ══ region: my prs commands (W4) ════════════════════════════════════════════
// My PRs commands ({@link FEATURE_MY_PRS}).

/** `my_prs_list` — the Host's cached list; re-fetched behind when stale. */
export function myPrsListCmd(): CmdPayload {
  return { kind: 'cmd', action: 'my_prs_list' }
}

/** `my_prs_refresh` — fetch from GitHub now; a fresh `my_prs` frame follows. */
export function myPrsRefreshCmd(): CmdPayload {
  return { kind: 'cmd', action: 'my_prs_refresh' }
}

// ══ region: mentions commands (T4) ══════════════════════════════════════════
// GitHub Mentions commands ({@link FEATURE_MENTIONS}).

/** `mentions_list` — the Host's cached mention list; re-fetched behind when stale. */
export function mentionsListCmd(): CmdPayload {
  return { kind: 'cmd', action: 'mentions_list' }
}

/** `mentions_refresh` — fetch from GitHub now; the result is pushed. */
export function mentionsRefreshCmd(): CmdPayload {
  return { kind: 'cmd', action: 'mentions_refresh' }
}

/** `mention_check_start` — start an AI session for a mention. */
export function mentionCheckStartCmd(key: string): CmdPayload {
  return { kind: 'cmd', action: 'mention_check_start', item_id: key }
}

/** `mention_dismiss` — dismiss a mention. */
export function mentionDismissCmd(key: string): CmdPayload {
  return { kind: 'cmd', action: 'mention_dismiss', item_id: key }
}

/** `mention_mark_read` — clear the unread dot (on GitHub too). */
export function mentionMarkReadCmd(key: string): CmdPayload {
  return { kind: 'cmd', action: 'mention_mark_read', item_id: key }
}

/** `mention_set_category` — move to a tab by hand; null lets Devdy sort it again. */
export function mentionSetCategoryCmd(key: string, category: 'reply' | 'fyi' | 'done' | null): CmdPayload {
  return { kind: 'cmd', action: 'mention_set_category', item_id: key, category: category ?? 'auto' }
}

/** `mention_mute` — never list this thread / its repo again. */
export function mentionMuteCmd(key: string, scope: 'thread' | 'repo'): CmdPayload {
  return { kind: 'cmd', action: 'mention_mute', item_id: key, scope }
}

/** `mention_unmute` — take an entry off the muted list (the Host re-fetches). */
export function mentionUnmuteCmd(scope: 'thread' | 'repo', target: string): CmdPayload {
  return { kind: 'cmd', action: 'mention_unmute', item_id: target, scope }
}

/** `mention_mutes_list` — answered with a {@link MentionMutesKind}. */
export function mentionMutesListCmd(): CmdPayload {
  return { kind: 'cmd', action: 'mention_mutes_list' }
}

/** `mentions_set_lookback` — how many days back to look; the Host re-fetches. */
export function mentionsSetLookbackCmd(days: number): CmdPayload {
  return { kind: 'cmd', action: 'mentions_set_lookback', days }
}

/** `mentions_set_ai_triage` — background AI sorting on / off. */
export function mentionsSetAiTriageCmd(enabled: boolean): CmdPayload {
  return { kind: 'cmd', action: 'mentions_set_ai_triage', enabled }
}

/** `mention_prompt_get` — answered with an {@link InboxPromptKind}. */
export function mentionPromptGetCmd(): CmdPayload {
  return { kind: 'cmd', action: 'mention_prompt_get' }
}

/** `mention_prompt_set` — like {@link prPromptSetCmd}, for the check prompt. */
export function mentionPromptSetCmd(choice: InboxPromptChoice): CmdPayload {
  return { kind: 'cmd', action: 'mention_prompt_set', ...promptChoiceFields(choice) }
}

// ══ region: slack commands (T5) ═════════════════════════════════════════════
// Slack Threads commands ({@link FEATURE_SLACK}).

/** `slack_threads_list` — list the tracked threads; `query` searches them
 * on the Host (host feature `slack_parity`; an older Host lists all). */
export function slackThreadsListCmd(query?: string | null): CmdPayload {
  const cmd: CmdPayload = { kind: 'cmd', action: 'slack_threads_list' }
  const q = query?.trim()
  if (q) cmd.query = q
  return cmd
}

/** `slack_thread_delete` — delete a thread (host feature `slack_parity`). */
export function slackThreadDeleteCmd(id: string): CmdPayload {
  return { kind: 'cmd', action: 'slack_thread_delete', item_id: id }
}

/** `slack_reply_translate` — a reply draft into English; answered with a
 * {@link SlackReplyTranslationKind} for `clientMsgId`. */
export function slackReplyTranslateCmd(text: string, clientMsgId: string): CmdPayload {
  return { kind: 'cmd', action: 'slack_reply_translate', text, client_msg_id: clientMsgId }
}

/** `slack_customers_list` — answered with a {@link SlackCustomersKind}. */
export function slackCustomersListCmd(): CmdPayload {
  return { kind: 'cmd', action: 'slack_customers_list' }
}

/** `slack_customer_mark` / `_unmark` — a thread's sender as a customer. */
export function slackCustomerCmd(mark: boolean, threadId: string, userId: string): CmdPayload {
  return {
    kind: 'cmd',
    action: mark ? 'slack_customer_mark' : 'slack_customer_unmark',
    item_id: threadId,
    user_id: userId,
  }
}

/** `slack_token_status` — answered with a {@link SlackTokenStatusKind}. */
export function slackTokenStatusCmd(): CmdPayload {
  return { kind: 'cmd', action: 'slack_token_status' }
}

/** `slack_file_get` — answered with a {@link SlackFileDataKind}. */
export function slackFileGetCmd(fileId: string): CmdPayload {
  return { kind: 'cmd', action: 'slack_file_get', item_id: fileId }
}

/** `slack_thread_get` — get a thread's full detail with messages. */
export function slackThreadGetCmd(id: string): CmdPayload {
  return { kind: 'cmd', action: 'slack_thread_get', item_id: id }
}

/** `slack_thread_reply` — post a reply to a thread. */
export function slackThreadReplyCmd(id: string, text: string, clientMsgId?: string): CmdPayload {
  const cmd: CmdPayload = { kind: 'cmd', action: 'slack_thread_reply', item_id: id, text }
  // Stable per draft: a re-send after a lost ack is posted once.
  if (clientMsgId) cmd.client_msg_id = clientMsgId
  return cmd
}

/** `slack_thread_refresh` — re-fetch a thread's messages. */
export function slackThreadRefreshCmd(id: string): CmdPayload {
  return { kind: 'cmd', action: 'slack_thread_refresh', item_id: id }
}

/** `slack_translate_thread` — translate the messages that have no translation yet. */
export function slackTranslateThreadCmd(id: string): CmdPayload {
  return { kind: 'cmd', action: 'slack_translate_thread', item_id: id }
}

/** `slack_thread_retranslate` — translate every message again (and refresh). */
export function slackThreadRetranslateCmd(id: string): CmdPayload {
  return { kind: 'cmd', action: 'slack_thread_retranslate', item_id: id }
}

/** `slack_thread_rename` — rename a thread in Devdy only. */
export function slackThreadRenameCmd(id: string, title: string): CmdPayload {
  return { kind: 'cmd', action: 'slack_thread_rename', item_id: id, title }
}

/** `slack_thread_set_project` — assign a project; null clears it. */
export function slackThreadSetProjectCmd(id: string, projectId: string | null): CmdPayload {
  const cmd: CmdPayload = { kind: 'cmd', action: 'slack_thread_set_project', item_id: id }
  if (projectId) cmd.project_id = projectId
  return cmd
}

/** `slack_thread_add` — add a thread by link; the ack names the thread. */
export function slackThreadAddCmd(link: string, projectId: string | null, clientMsgId?: string): CmdPayload {
  const cmd: CmdPayload = { kind: 'cmd', action: 'slack_thread_add', text: link }
  if (projectId) cmd.project_id = projectId
  if (clientMsgId) cmd.client_msg_id = clientMsgId
  return cmd
}

/** `slack_thread_start_session` — a new session in `projectId` asked `prompt`
 * with the thread attached; the ack names the run. */
export function slackThreadStartSessionCmd(
  id: string,
  projectId: string,
  prompt: string,
  clientMsgId?: string,
): CmdPayload {
  const cmd: CmdPayload = { kind: 'cmd', action: 'slack_thread_start_session', item_id: id, project_id: projectId, text: prompt }
  if (clientMsgId) cmd.client_msg_id = clientMsgId
  return cmd
}

/** `slack_thread_start_session` with `draft`: a new, unstarted session in
 * `projectId` linked to the thread; the ack names the run (host feature
 * `linked_sessions`). */
export function slackThreadDraftSessionCmd(id: string, projectId: string, clientMsgId?: string): CmdPayload {
  const cmd: CmdPayload = {
    kind: 'cmd',
    action: 'slack_thread_start_session',
    item_id: id,
    project_id: projectId,
    draft: true,
  }
  if (clientMsgId) cmd.client_msg_id = clientMsgId
  return cmd
}

// ══ region: linked-session commands ═════════════════════════════════════════
// Linked sessions (host feature {@link FEATURE_LINKED_SESSIONS}).

/** `linked_runs_list` — answered with a {@link LinkedRunsKind}. */
export function linkedRunsListCmd(kind: LinkKindWire, id: string): CmdPayload {
  return { kind: 'cmd', action: 'linked_runs_list', link_kind: kind, item_id: id }
}

/** `linked_run_unlink` — the Host answers with the target's fresh list. */
export function linkedRunUnlinkCmd(kind: LinkKindWire, id: string, runId: string): CmdPayload {
  return { kind: 'cmd', action: 'linked_run_unlink', link_kind: kind, item_id: id, run_id: runId }
}

/** `linked_run_link` — link a target picked into a session's composer to it
 * (host feature `run_links`); the Host answers with both fresh lists. */
export function linkedRunLinkCmd(
  kind: LinkKindWire,
  id: string,
  runId: string,
  source: 'picker' | 'captured' = 'picker',
): CmdPayload {
  const cmd: CmdPayload = { kind: 'cmd', action: 'linked_run_link', link_kind: kind, item_id: id, run_id: runId }
  if (source !== 'picker') cmd.link_source = source
  return cmd
}

/** `run_upload_file` — a file attached in the composer (host feature
 * `file_upload`): the Host writes it under the project's `.devdy/uploads/`
 * and acks with its absolute path (`item_id`), attached like a desktop file. */
export function runUploadFileCmd(
  target: { runId: string } | { projectId: string },
  name: string,
  dataBase64: string,
  clientMsgId?: string,
): CmdPayload {
  const cmd: CmdPayload = { kind: 'cmd', action: 'run_upload_file', file_name: name, data_base64: dataBase64 }
  if ('runId' in target) cmd.run_id = target.runId
  else cmd.project_id = target.projectId
  if (clientMsgId) cmd.client_msg_id = clientMsgId
  return cmd
}

/** `run_tool_result` — a tool call's full output from the run log; answered
 * with a {@link ToolResultKind}. */
export function runToolResultCmd(runId: string, toolUseId: string): CmdPayload {
  return { kind: 'cmd', action: 'run_tool_result', run_id: runId, item_id: toolUseId }
}

/** `run_prompt_index` — every user prompt of a run; answered with a
 * {@link PromptIndexKind}. */
export function runPromptIndexCmd(runId: string): CmdPayload {
  return { kind: 'cmd', action: 'run_prompt_index', run_id: runId }
}

/** `run_links_list` — what a session is linked to; answered with a {@link RunLinksKind}. */
export function runLinksListCmd(runId: string): CmdPayload {
  return { kind: 'cmd', action: 'run_links_list', run_id: runId }
}

/** `item_start_session` — a new, unstarted session in `projectId` linked to a
 * note / todo; the ack names the run. */
export function itemStartSessionCmd(
  kind: 'note' | 'todo',
  id: string,
  projectId: string,
  clientMsgId?: string,
): CmdPayload {
  const cmd: CmdPayload = { kind: 'cmd', action: 'item_start_session', link_kind: kind, item_id: id, project_id: projectId }
  if (clientMsgId) cmd.client_msg_id = clientMsgId
  return cmd
}

// ══ region: push commands ═══════════════════════════════════════════════════
// Web Push commands ({@link FEATURE_PUSH}).

/** `push_config` — answered with a {@link PushConfigKind}. */
export function pushConfigCmd(endpoint: string | null): CmdPayload {
  const cmd: CmdPayload = { kind: 'cmd', action: 'push_config' }
  if (endpoint) cmd.endpoint = endpoint
  return cmd
}

/** `push_visibility` — the app went to / came back from the background. */
export function pushVisibilityCmd(visible: boolean): CmdPayload {
  return { kind: 'cmd', action: 'push_visibility', visible }
}

/** `push_subscribe` — the Host replies with a fresh {@link PushConfigKind}. */
export function pushSubscribeCmd(
  sub: { endpoint: string; p256dh: string; auth: string; label: string },
  auto = false,
): CmdPayload {
  const cmd: CmdPayload = { kind: 'cmd', action: 'push_subscribe', ...sub }
  if (auto) cmd.auto = true
  return cmd
}

/** `push_unsubscribe`. */
export function pushUnsubscribeCmd(endpoint: string): CmdPayload {
  return { kind: 'cmd', action: 'push_unsubscribe', endpoint }
}

/** `push_test` — a test notification to this device. */
export function pushTestCmd(endpoint: string): CmdPayload {
  return { kind: 'cmd', action: 'push_test', endpoint }
}

/** `push_events_set` — this device's own kinds; answered with a fresh
 * {@link PushConfigKind}. */
export function pushEventsSetCmd(endpoint: string, events: PushEventsWire): CmdPayload {
  return { kind: 'cmd', action: 'push_events_set', endpoint, events }
}

// ══ region: run lifecycle commands ══════════════════════════════════════════
// Run lifecycle (FEATURE_RUN_ACTIONS).

/** Rename (or clear) a run's title. An empty/whitespace title clears it. */
export function runRenameCmd(runId: string, title: string): CmdPayload {
  return { kind: 'cmd', action: 'run_rename', run_id: runId, title }
}

/** Pin or unpin a run. `enabled` = true → pinned. */
export function runSetPinnedCmd(runId: string, pinned: boolean): CmdPayload {
  return { kind: 'cmd', action: 'run_set_pinned', run_id: runId, enabled: pinned }
}

/** Delete a run (refused if protected on the Host). */
export function runDeleteCmd(runId: string): CmdPayload {
  return { kind: 'cmd', action: 'run_delete', run_id: runId }
}

/** Rerun (clone) an issue/PR run. The new run_id arrives via the next run_list push. */
export function runRerunCmd(runId: string): CmdPayload {
  return { kind: 'cmd', action: 'run_rerun', run_id: runId }
}

/** Mark a finished run unread again (shows the unread dot). */
export function runMarkUnreadCmd(runId: string): CmdPayload {
  return { kind: 'cmd', action: 'run_mark_unread', run_id: runId }
}

// Session menu / History (host feature {@link FEATURE_RUN_MENU}).

/** Protect a run (kept by Clear all, refused by delete) or lift it. */
export function runSetProtectedCmd(runId: string, on: boolean): CmdPayload {
  return { kind: 'cmd', action: 'run_set_protected', run_id: runId, enabled: on }
}

/** Fetch an issue / PR run's content again (its result is kept). */
export function runRefetchCmd(runId: string): CmdPayload {
  return { kind: 'cmd', action: 'run_refetch', run_id: runId }
}

/** A run's log: path and the end of the file ({@link RunLogKind}). */
export function runLogReadCmd(runId: string): CmdPayload {
  return { kind: 'cmd', action: 'run_log_read', run_id: runId }
}

/** One page of the Dashboard History ({@link RunHistoryPageKind}). */
export function runHistoryListCmd(opts: {
  query?: string | null
  unreadOnly?: boolean
  before?: { at: string; id: string } | null
  limit?: number
}): CmdPayload {
  const cmd: CmdPayload = { kind: 'cmd', action: 'run_history_list', unread_only: !!opts.unreadOnly }
  const q = opts.query?.trim()
  if (q) cmd.query = q
  if (opts.before) {
    cmd.before_at = opts.before.at
    cmd.before_id = opts.before.id
  }
  if (opts.limit) cmd.limit = opts.limit
  return cmd
}

/** Mark every unread History run read (only the search's matches when there
 * is one); the marked ids come back in {@link RunsMarkedSeenKind}. */
export function runsMarkAllSeenCmd(query?: string | null): CmdPayload {
  const cmd: CmdPayload = { kind: 'cmd', action: 'runs_mark_all_seen' }
  const q = query?.trim()
  if (q) cmd.query = q
  return cmd
}

/** Undo of mark-all-read. */
export function runsMarkUnreadCmd(runIds: string[]): CmdPayload {
  return { kind: 'cmd', action: 'runs_mark_unread', run_ids: runIds }
}

/** Delete every stopped, unprotected run of a project (the ack's `count`). */
export function runsClearAllCmd(projectId: string): CmdPayload {
  return { kind: 'cmd', action: 'runs_clear_all', project_id: projectId }
}

// Fetch Issue / PR (host feature {@link FEATURE_RUN_FETCH}).

/** A project's repos, for echoing what a pasted link names ({@link FetchReposKind}). */
export function runFetchReposCmd(projectId: string): CmdPayload {
  return { kind: 'cmd', action: 'run_fetch_repos', project_id: projectId }
}

/** Fetch the issue / PR a pasted link names into a new run of the project (the
 * Host resolves the repo from the link; the ack names the run). A re-send with
 * the same `clientMsgId` gets the same run back. */
export function runFetchCmd(projectId: string, url: string, clientMsgId: string, linkedIssue?: number | null): CmdPayload {
  const cmd: CmdPayload = {
    kind: 'cmd',
    action: 'run_fetch',
    project_id: projectId,
    source_url: url.trim(),
    client_msg_id: clientMsgId,
  }
  if (linkedIssue != null) cmd.linked_issue = linkedIssue
  return cmd
}

// Power-loss recovery (host feature {@link FEATURE_RUN_RECOVERY}).

/** The interrupted sessions ({@link InterruptedRunsKind}). */
export function interruptedRunsListCmd(): CmdPayload {
  return { kind: 'cmd', action: 'interrupted_runs_list' }
}

/** Resume these interrupted runs (a conductor brings its workers). A re-send
 * with the same `clientMsgId` is answered once. */
export function interruptedRunsResumeCmd(runIds: string[], clientMsgId: string): CmdPayload {
  return { kind: 'cmd', action: 'interrupted_runs_resume', run_ids: runIds, client_msg_id: clientMsgId }
}

/** Dismiss these interrupted runs (marked cancelled). */
export function interruptedRunsDismissCmd(runIds: string[], clientMsgId: string): CmdPayload {
  return { kind: 'cmd', action: 'interrupted_runs_dismiss', run_ids: runIds, client_msg_id: clientMsgId }
}

// ══ region: handoff commands ════════════════════════════════════════════════
// Handoff commands ({@link FEATURE_HANDOFF}).

/**
 * `handoff_run` — hand the run over to `engine`. The Host writes the run's
 * transcript (from its log) for the new run, starts it with `seed` (`{path}` is
 * the transcript file, `{engine}` the previous engine) and acks with its id.
 */
export function handoffRunCmd(
  runId: string,
  engine: string,
  seed: string,
  opts: { model?: string; permissionMode?: string; overrideBudget?: boolean } = {},
): CmdPayload {
  const cmd: CmdPayload = { kind: 'cmd', action: 'handoff_run', run_id: runId, engine, text: seed }
  if (opts.model) cmd.model = opts.model
  if (opts.permissionMode) cmd.permission_mode = opts.permissionMode
  if (opts.overrideBudget) cmd.override_budget = true
  return cmd
}

// ══ region: radar commands (T6) ═════════════════════════════════════════════
// Radar commands ({@link FEATURE_RADAR}).

/**
 * `radar_list` — fetch saved board snapshots. The ack carries a {@link RadarKind}
 * frame with the boards. Pass an empty array to get all radar-covered projects.
 */
export function radarListCmd(projectIds: string[] = []): CmdPayload {
  const cmd: CmdPayload = { kind: 'cmd', action: 'radar_list' }
  if (projectIds.length) cmd.project_ids = projectIds
  return cmd
}

/**
 * `radar_refresh` — fetch the boards from GitHub on the Host (the desktop's
 * Refresh), then a {@link RadarKind} frame with them and each failure. Acked
 * at once; the frame follows when the fetch ends.
 */
export function radarRefreshCmd(projectIds: string[] = []): CmdPayload {
  const cmd: CmdPayload = { kind: 'cmd', action: 'radar_refresh' }
  if (projectIds.length) cmd.project_ids = projectIds
  return cmd
}

/** `radar_settings_set` — the radar settings as the desktop keeps them
 * (`{thresholds, stages, testers, hidden, hideUnassigned}`). */
export function radarSettingsSetCmd(settings: Record<string, unknown>): CmdPayload {
  return { kind: 'cmd', action: 'radar_settings_set', settings }
}

// ══ region: runtime / processes commands (T3) ═══════════════════════════════
// Process commands ({@link FEATURE_PROCESSES}).

/** `list_processes` — fetch the current background-process snapshot. */
export function listProcessesCmd(): CmdPayload {
  return { kind: 'cmd', action: 'list_processes' }
}

/** `kill_process` — stop a Devdy-managed process entry by its id (SEC-013). */
export function killProcessCmd(entryId: string, force = false): CmdPayload {
  return force
    ? { kind: 'cmd', action: 'kill_process', item_id: entryId, force: true }
    : { kind: 'cmd', action: 'kill_process', item_id: entryId }
}

/** `kill_pid` — stop one specific pid inside a tracked non-infra entry (SEC-013). */
export function killPidCmd(pid: number): CmdPayload {
  return { kind: 'cmd', action: 'kill_pid', item_id: String(pid) }
}

/** `cleanup_leftovers` — stop the leftover / orphan entries the screen lists
 * (the Host skips any that are no longer leftover / orphan). */
export function cleanupLeftoversCmd(ids: string[]): CmdPayload {
  return { kind: 'cmd', action: 'cleanup_leftovers', item_ids: ids }
}

// ---- Session link payload (per-run link: QR / copy / manual) ----

/**
 * The per-session link the Host mints (Phase 3). It carries the high-entropy
 * `link_secret` (the QR/copy channel) but NOT the OTP — the OTP is shown on the
 * Host screen (a second out-of-band channel) and typed by the user. The
 * effective E2E key is `KDF(link_secret, otp)`, so a wrong OTP just yields a
 * different key with no comparison oracle.
 */
export interface SessionLinkPayload {
  /** WSS URL of the relay the Controller dials. */
  relay_url: string
  /** Host fingerprint (hex, 64 chars) for MITM detection (SEC-006). */
  host_fingerprint: string
  /** Per-session relay join key (used where the old code used `pair_code`). */
  rendezvous_code: string
  /** The single run this link controls (everything is scoped to it). */
  run_id: string
  /** High-entropy link secret (hex). Out-of-band; the base of the E2E KDF. */
  link_secret: string
}

/** A parse failure for a session link, with a user-facing reason. */
export class SessionLinkParseError extends Error {
  constructor(message: string) {
    super(message)
    this.name = 'SessionLinkParseError'
  }
}

/**
 * Parse a {@link SessionLinkPayload} from a raw string. Accepts:
 *   1. A controller URL whose HASH carries the five URL-encoded params
 *      (`…/controller.html#relay_url=…&host_fingerprint=…&rendezvous_code=…&run_id=…&link_secret=…`).
 *   2. A bare `k=v&k=v` fragment (the hash pasted without the URL).
 *   3. A bare JSON object with the same fields (manual paste convenience).
 *
 * @throws {SessionLinkParseError} when required fields are missing/invalid.
 */
export function parseSessionLink(raw: string): SessionLinkPayload {
  const text = raw.trim()
  if (!text) throw new SessionLinkParseError('Empty link input')

  // 1. Bare JSON.
  const asJson = tryParseJson(text)
  if (asJson) return fromRecord(asJson)

  // 2. URL: read the fragment (params or JSON) first, then the query string.
  const fromUrl = tryParseUrl(text)
  if (fromUrl) return fromUrl

  // 3. Bare "k=v&k=v" params (fragment pasted without the URL).
  const params = tryParseParams(text)
  if (params) return fromRecord(params)

  throw new SessionLinkParseError('Unrecognized link (expected the controller link or its params)')
}

function tryParseJson(text: string): Record<string, unknown> | null {
  if (!(text.startsWith('{') && text.endsWith('}'))) return null
  try {
    const v: unknown = JSON.parse(text)
    return v && typeof v === 'object' ? (v as Record<string, unknown>) : null
  } catch {
    return null
  }
}

function tryParseUrl(text: string): SessionLinkPayload | null {
  let url: URL
  try {
    url = new URL(text)
  } catch {
    return null
  }
  // Fragment carries the params (or, tolerantly, JSON).
  const frag = url.hash.replace(/^#/, '')
  if (frag) {
    const fragJson = tryParseJson(decodeURIComponent(frag))
    if (fragJson) return fromRecord(fragJson)
    const fragParams = tryParseParams(frag)
    if (fragParams && fragParams.rendezvous_code) return fromRecord(fragParams)
  }
  // Fall back to query params.
  const q = url.searchParams
  if (q.get('rendezvous_code')) {
    return fromRecord({
      relay_url: q.get('relay_url') ?? '',
      host_fingerprint: q.get('host_fingerprint') ?? '',
      rendezvous_code: q.get('rendezvous_code') ?? '',
      run_id: q.get('run_id') ?? '',
      link_secret: q.get('link_secret') ?? '',
    })
  }
  return null
}

function tryParseParams(text: string): Record<string, unknown> | null {
  if (!text.includes('=')) return null
  const params = new URLSearchParams(text)
  const out: Record<string, unknown> = {}
  for (const [k, v] of params) out[k] = v
  return Object.keys(out).length ? out : null
}

function fromRecord(o: Record<string, unknown>): SessionLinkPayload {
  const relay_url = strField(o, 'relay_url')
  const host_fingerprint = strField(o, 'host_fingerprint')
  const rendezvous_code = strField(o, 'rendezvous_code')
  const run_id = strField(o, 'run_id')
  const link_secret = strField(o, 'link_secret')
  if (!relay_url) throw new SessionLinkParseError('Missing relay_url')
  if (!/^wss:\/\//i.test(relay_url)) {
    throw new SessionLinkParseError('relay_url must be a wss:// URL (encrypted transport required)')
  }
  if (!isHex(host_fingerprint) || host_fingerprint.length !== 64) {
    throw new SessionLinkParseError('Missing or invalid host_fingerprint')
  }
  if (!rendezvous_code) throw new SessionLinkParseError('Missing rendezvous_code')
  if (!run_id) throw new SessionLinkParseError('Missing run_id')
  if (!isHex(link_secret) || link_secret.length < 32) {
    throw new SessionLinkParseError('Missing or invalid link_secret')
  }
  return { relay_url, host_fingerprint, rendezvous_code, run_id, link_secret }
}

function strField(o: Record<string, unknown>, key: string): string {
  const v = o[key]
  return typeof v === 'string' ? v.trim() : ''
}

// ---- Hex helpers (lowercase, matching Rust `pairing_hex`) ----

/** True if `s` is a non-empty, even-length string of hex digits. */
export function isHex(s: unknown): s is string {
  return typeof s === 'string' && s.length > 0 && s.length % 2 === 0 && /^[0-9a-fA-F]+$/.test(s)
}

/** Lowercase-hex encode bytes (matches Rust `pairing_hex`). */
export function toHex(bytes: Uint8Array): string {
  let s = ''
  for (const b of bytes) s += b.toString(16).padStart(2, '0')
  return s
}

/**
 * Decode a hex string to bytes (matches Rust `pairing_unhex`).
 * @throws {SessionLinkParseError} on odd length or an invalid character.
 */
export function fromHex(s: string): Uint8Array {
  const len = s.length
  if (!isHex(s)) throw new SessionLinkParseError(`invalid hex: ${len} chars`)
  const out = new Uint8Array(s.length / 2)
  for (let i = 0; i < out.length; i += 1) {
    out[i] = parseInt(s.slice(i * 2, i * 2 + 2), 16)
  }
  return out
}

/** UTF-8/base64 helpers for the handshake control cipher (base64 of JSON). */
export function utf8ToBase64(s: string): string {
  const bytes = new TextEncoder().encode(s)
  let bin = ''
  for (const b of bytes) bin += String.fromCharCode(b)
  return btoa(bin)
}

/** Decode a base64 string to a UTF-8 string (handshake JSON). */
export function base64ToUtf8(b64: string): string {
  const bin = atob(b64)
  const bytes = new Uint8Array(bin.length)
  for (let i = 0; i < bin.length; i += 1) bytes[i] = bin.charCodeAt(i)
  return new TextDecoder().decode(bytes)
}

// ══ region: app settings commands ═══════════════════════════════════════════
// Host feature {@link FEATURE_APP_SETTINGS}.

/** `app_settings_get` — an {@link AppSettingsKind} frame, then the prompt library. */
export function appSettingsGetCmd(): CmdPayload {
  return { kind: 'cmd', action: 'app_settings_get' }
}

/** `app_settings_set` — write some of the editable settings (key → value). */
export function appSettingsSetCmd(settings: Record<string, string>): CmdPayload {
  return { kind: 'cmd', action: 'app_settings_set', settings }
}

/** `saved_prompt_add` — keyed by this browser's id, so a re-send adds nothing. */
export function savedPromptAddCmd(id: string, title: string, body: string): CmdPayload {
  return { kind: 'cmd', action: 'saved_prompt_add', item_id: id, client_msg_id: id, title, content: body }
}

export function savedPromptUpdateCmd(id: string, title: string, body: string): CmdPayload {
  return { kind: 'cmd', action: 'saved_prompt_update', item_id: id, title, content: body }
}

export function savedPromptDeleteCmd(id: string): CmdPayload {
  return { kind: 'cmd', action: 'saved_prompt_delete', item_id: id }
}

/** `saved_prompts_reorder` — the library in this order (unknown ids last). */
export function savedPromptsReorderCmd(ids: string[]): CmdPayload {
  return { kind: 'cmd', action: 'saved_prompts_reorder', item_ids: ids }
}

/** `devices_list` — a {@link DevicesKind} frame. */
export function devicesListCmd(): CmdPayload {
  return { kind: 'cmd', action: 'devices_list' }
}

// ---- Settings mirror commands ({@link FEATURE_SETTINGS_MIRROR}) -------------

/** `settings_snapshot` — a {@link SettingsSnapshotKind} frame. */
export function settingsSnapshotCmd(): CmdPayload {
  return { kind: 'cmd', action: 'settings_snapshot' }
}

/** `settings_set_default_engine` — `claude` | `codex`. */
export function settingsSetDefaultEngineCmd(engine: string): CmdPayload {
  return { kind: 'cmd', action: 'settings_set_default_engine', engine }
}

/** `settings_set_engine_model` — `''` = engine default. */
export function settingsSetEngineModelCmd(engine: string, model: string): CmdPayload {
  return { kind: 'cmd', action: 'settings_set_engine_model', engine, model }
}

/** `settings_set_default_claude_account` — switches the global default. */
export function settingsSetDefaultClaudeAccountCmd(accountId: string): CmdPayload {
  return { kind: 'cmd', action: 'settings_set_default_claude_account', item_id: accountId }
}

/** `settings_set_claude_auto_balance` — enable / disable the balancer. */
export function settingsSetClaudeAutoBalanceCmd(enabled: boolean): CmdPayload {
  return { kind: 'cmd', action: 'settings_set_claude_auto_balance', enabled }
}

/** `settings_set_default_codex_account` — switches the global Codex default. */
export function settingsSetDefaultCodexAccountCmd(accountId: string): CmdPayload {
  return { kind: 'cmd', action: 'settings_set_default_codex_account', item_id: accountId }
}

/** `settings_set_codex_auto_balance` — enable / disable the Codex balancer. */
export function settingsSetCodexAutoBalanceCmd(enabled: boolean): CmdPayload {
  return { kind: 'cmd', action: 'settings_set_codex_auto_balance', enabled }
}

// ---- Engines status ({@link FEATURE_ENGINES_STATUS}) -----------------------

/** `engines.status` — an {@link EnginesStatusKind} frame. Read-only. */
export function enginesStatusCmd(): CmdPayload {
  return { kind: 'cmd', action: 'engines.status' }
}

/** `device_sync_devices` — answered by a {@link DeviceSyncDevicesKind}. */
export function deviceSyncDevicesCmd(): CmdPayload {
  return { kind: 'cmd', action: 'device_sync_devices', sync: {} }
}

/** `device_sync_analyze` — progress then a {@link DeviceSyncResultKind} (`op: analyze`). */
export function deviceSyncAnalyzeCmd(input: {
  requestId: string
  deviceId: string
  alias: string
  categories: string[]
}): CmdPayload {
  return {
    kind: 'cmd',
    action: 'device_sync_analyze',
    request_id: input.requestId,
    sync: { device_id: input.deviceId, alias: input.alias, categories: [...input.categories] },
  }
}

/** `device_sync_apply` — progress then a {@link DeviceSyncResultKind} (`op: apply`); applied
 * once per `client_msg_id`. */
export function deviceSyncApplyCmd(input: {
  requestId: string
  planId: string
  choices: Record<string, 'a' | 'b'>
  clientMsgId: string
}): CmdPayload {
  return {
    kind: 'cmd',
    action: 'device_sync_apply',
    request_id: input.requestId,
    client_msg_id: input.clientMsgId,
    sync: { plan_id: input.planId, choices: { ...input.choices } },
  }
}

/** `device_sync_discard` — drop an analysed plan (the user cancelled). */
export function deviceSyncDiscardCmd(planId: string): CmdPayload {
  return { kind: 'cmd', action: 'device_sync_discard', sync: { plan_id: planId } }
}
