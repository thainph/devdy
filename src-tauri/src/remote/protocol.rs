//! Wire protocol for the Host agent (SRS §5), the Host-side mirror of the
//! relay's `relay/src/protocol.rs`.
//!
//! The Host is a relay *client*: it sends control frames (`register_host`,
//! `create_pair`, `revoke`) and data frames (`stream`,
//! `permission_request`, `control`), and receives `room_ready`, `peer_left`,
//! `error` plus data frames from the Controller.
//!
//! Field names / `t` discriminant MUST match the relay so `serde_json` round
//! trips over the wire. The `cipher` payload is opaque to the relay — the Host
//! seals/opens it with the E2E session key (`remote_e2e`).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Frame type carried in the envelope's `t` field — identical wire strings to
/// the relay's `FrameType` (snake_case).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameType {
    // Control frames.
    RegisterHost,
    Join,
    RoomReady,
    PeerLeft,
    Revoke,
    Error,
    CreatePair,
    HandshakeDone,
    /// Application-level heartbeat that keeps the host↔relay socket warm through
    /// idle-killing proxies once a run stops streaming (see the relay for details).
    Keepalive,
    /// Device sync: ask the relay which other Hosts are online (host token).
    ListHosts,
    /// Device sync: the relay's answer to `list_hosts`.
    Hosts,

    // Data frames (opaque cipher, forwarded by room_id).
    Stream,
    PermissionRequest,
    Cmd,
    Control,
}

/// The relay envelope (SRS §5.1). Only `t` + `room_id` are meaningful to the
/// relay; `cipher` is E2E-encrypted end to end.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Envelope {
    pub t: FrameType,

    #[serde(default)]
    pub room_id: String,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cipher: Option<String>,

    // ---- control-frame-only fields ----
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,

    /// `register_host`: random id of this app launch, so the relay can tell a
    /// reconnect of this app from another machine using the same `device_id`.
    /// Older relays ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_token: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pair_code: Option<String>,

    /// `create_pair`: request a persistent (durable-reconnect) rendezvous.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persistent: Option<bool>,

    /// `create_pair` / `revoke` / `room_ready`: the relay listen slot. Absent =
    /// the session slot; `"login"` = password login.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,

    /// `register_host`: the alias + app version this Host is listed under in
    /// `list_hosts` (both absent = not listed). Older relays ignore them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,

    /// `hosts`: the online Hosts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hosts: Option<Vec<HostPresence>>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// One online Host in a relay `hosts` answer (wire names match the relay).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostPresence {
    pub device_id: String,
    #[serde(default)]
    pub alias: String,
    #[serde(default)]
    pub app_version: String,
}

impl Envelope {
    fn bare(t: FrameType) -> Self {
        Envelope {
            t,
            room_id: String::new(),
            seq: None,
            cipher: None,
            device_id: None,
            instance_id: None,
            auth_token: None,
            pair_code: None,
            persistent: None,
            slot: None,
            alias: None,
            app_version: None,
            hosts: None,
            code: None,
            message: None,
        }
    }

    /// `register_host { device_id, auth_token }` (FR-001). The auth_token is
    /// read from the keyring by the caller — never hardcoded (SEC-001).
    pub fn register_host(device_id: impl Into<String>, auth_token: impl Into<String>) -> Self {
        let mut e = Self::bare(FrameType::RegisterHost);
        e.device_id = Some(device_id.into());
        e.auth_token = Some(auth_token.into());
        e
    }

    /// `register_host` that also lists this Host for device sync under
    /// `alias` (`None` = not listed).
    pub fn register_host_listed(
        device_id: impl Into<String>,
        auth_token: impl Into<String>,
        listing: Option<(String, String)>,
    ) -> Self {
        let mut e = Self::register_host(device_id, auth_token);
        e.instance_id = Some(crate::remote::instance_id().to_string());
        if let Some((alias, app_version)) = listing {
            e.alias = Some(alias);
            e.app_version = Some(app_version);
        }
        e
    }

    /// `list_hosts { auth_token, device_id }` — the other online Hosts.
    pub fn list_hosts(auth_token: impl Into<String>, device_id: impl Into<String>) -> Self {
        let mut e = Self::bare(FrameType::ListHosts);
        e.auth_token = Some(auth_token.into());
        e.device_id = Some(device_id.into());
        e
    }

    /// `join { pair_code }` — this Devdy acting as a Controller.
    pub fn join(pair_code: impl Into<String>) -> Self {
        let mut e = Self::bare(FrameType::Join);
        e.pair_code = Some(pair_code.into());
        e
    }

    /// `create_pair { pair_code }` (FR-002). Registers a pending pair with the
    /// relay; the relay replies `room_ready` carrying the assigned room_id.
    pub fn create_pair(pair_code: impl Into<String>) -> Self {
        let mut e = Self::bare(FrameType::CreatePair);
        e.pair_code = Some(pair_code.into());
        e
    }

    /// `create_pair { pair_code, persistent }` — a standing rendezvous that does
    /// not expire by PAIR_TTL, for durable device reconnect.
    pub fn create_pair_persistent(pair_code: impl Into<String>, persistent: bool) -> Self {
        let mut e = Self::create_pair(pair_code);
        e.persistent = Some(persistent);
        e
    }

    /// `create_pair` in a named listen slot (password login).
    pub fn create_pair_slot(pair_code: impl Into<String>, slot: impl Into<String>) -> Self {
        let mut e = Self::create_pair_persistent(pair_code, true);
        e.slot = Some(slot.into());
        e
    }

    /// Stop listening in a named slot (password login disabled).
    pub fn revoke_slot(slot: impl Into<String>) -> Self {
        let mut e = Self::revoke(String::new());
        e.slot = Some(slot.into());
        e
    }

    /// `revoke { room_id }` (FR-010) — Host asks the relay to close the room; an
    /// empty `room_id` ends the session (stop listening + close the room).
    pub fn revoke(room_id: impl Into<String>) -> Self {
        let mut e = Self::bare(FrameType::Revoke);
        e.room_id = room_id.into();
        e
    }

    /// `keepalive { room_id }` — periodic heartbeat that keeps the host↔relay
    /// socket warm (and refreshes the room idle clock) when no run is streaming.
    pub fn keepalive(room_id: impl Into<String>) -> Self {
        let mut e = Self::bare(FrameType::Keepalive);
        e.room_id = room_id.into();
        e
    }

    /// A data frame carrying a sealed (or, for the handshake, plaintext-base64)
    /// `cipher` routed by `room_id`.
    pub fn data(t: FrameType, room_id: impl Into<String>, cipher: String, seq: u64) -> Self {
        let mut e = Self::bare(t);
        e.room_id = room_id.into();
        e.cipher = Some(cipher);
        e.seq = Some(seq);
        e
    }
}

/// The decrypted business payload carried in a data frame's `cipher` (SRS §5.2).
///
/// Host→Controller uses [`StreamPayload`]; Controller→Host uses [`CmdPayload`].
/// Serialized as `{ "kind": "...", ... }`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum StreamPayload {
    /// Raw stream-json SDK message (`run:event`).
    Stream {
        run_id: String,
        event: serde_json::Value,
    },
    /// A console/output line (`run:output`).
    Output {
        run_id: String,
        line: String,
        #[serde(default)]
        is_stderr: bool,
    },
    /// Several consecutive output lines of one run, coalesced into a single
    /// frame to cut per-line WebSocket + AEAD overhead on a mobile link.
    ///
    /// Only sent to a Controller that advertised [`FEATURE_OUTPUT_BATCH`] in its
    /// first frame's `client_features`; older bundles keep receiving one
    /// [`StreamPayload::Output`] per line. Lines are in emission order and must
    /// be applied in order — a batch is exactly the `Output` frames it replaces.
    OutputBatch {
        run_id: String,
        lines: Vec<OutputLine>,
    },
    /// A tool permission request forwarded to the Controller (FR-006/BR-007).
    PermissionRequest {
        run_id: String,
        request_id: String,
        tool: String,
        input: serde_json::Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        /// A broker prompt (gh / glab / ssh / aws / az / terraform / wrangler): answer it
        /// once only — Always is refused for it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        once_only: bool,
        /// The prompt comes from a conductor worker: its conductor's run id, so
        /// the Controller can name the session it belongs to (workers are not in
        /// the run list).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conductor_run_id: Option<String>,
    },
    /// The run finished (`run:done`).
    Done { run_id: String, status: String },
    /// A batch of replayed history lines (FR-005). `done` marks the last batch.
    History {
        run_id: String,
        lines: Vec<String>,
        done: bool,
    },
    /// One page of a run's log, answering a `request_history` / `open_run`
    /// that carried a [`HistoryCursor`] ([`FEATURE_HISTORY_PAGING`]). Batched
    /// like [`StreamPayload::History`]: every frame of a page repeats the same
    /// cursors and `done` marks the last one. Cursors are byte offsets into the
    /// run log, always on a record boundary.
    HistoryPage {
        run_id: String,
        lines: Vec<String>,
        done: bool,
        /// `tail` | `before` | `after` | `from` — what the page answers. A
        /// `reset` page is always a `tail`.
        mode: String,
        /// Byte offset the first line starts at (pass as `before` for older).
        start: u64,
        /// Byte offset just past the last line (pass as `after` for newer).
        end: u64,
        /// There is log content before `start`.
        has_older: bool,
        /// A `from` page stopped short of the log's end (or of `until`):
        /// there is more after `end` ([`FEATURE_PROMPT_INDEX`]).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        has_newer: bool,
        /// Fingerprint of the log's first record; a mismatch on `after` means
        /// the log was rewritten.
        log_id: String,
        /// The `after` cursor no longer fits the log (rewritten / too far
        /// behind): this is a fresh tail that replaces what the Controller has.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        reset: bool,
        /// The run's `system` init record, when a tail page starts past it (the
        /// parser needs the model id).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preamble: Option<String>,
    },
    /// An advisory the Host sends the Controller (e.g. "already handled").
    Notice {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<String>,
        text: String,
    },
    /// Correlated acknowledgement for a controller command. The Controller only
    /// clears its draft after an accepted ack from the Host.
    CommandAck {
        command_id: String,
        action: String,
        accepted: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// `start_run` that created a new session: the new run's id.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<String>,
        /// `todo_add` / `note_add`: the new item's id.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item_id: Option<String>,
        /// How many things the command changed: `cleanup_leftovers` (entries
        /// stopped), `runs_clear_all` (runs deleted) ([`FEATURE_RUN_MENU`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        count: Option<u64>,
    },
    /// Correlated permission outcome so an old response cannot clear a newer
    /// pending request in the Controller UI.
    PermissionResolved {
        run_id: String,
        request_id: String,
        accepted: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// Answers with an Always scope only: whether the standing choice was
        /// handed to the desktop to keep (false = it applied once only, e.g.
        /// the tool has no per-tool Always or the run has no project).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remembered: Option<bool>,
    },
    /// An opaque session token (Host → Controller) minted once the OTP gate is
    /// passed. Lets the Controller reconnect within the sliding idle window
    /// without re-entering the OTP. Sealed like any other stream payload.
    SessionToken {
        /// Opaque bearer token the Controller persists (localStorage).
        token: String,
        /// The single bound run this session controls.
        run_id: String,
        /// The relay rendezvous code the Controller rejoins on.
        rendezvous_code: String,
        /// Absolute idle expiry (Unix seconds); slides forward on activity.
        idle_expires_at: u64,
        /// What this Host supports beyond the base protocol ([`HOST_FEATURES`]).
        /// An older Host omits it, and a newer Controller then hides the
        /// screens and buttons it would only get refused for.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        host_features: Vec<String>,
        /// The desktop's UI language (`en` / `vi`), for the Controller's
        /// "Follow Host" language. An older Host omits it; the Controller then
        /// follows the browser language.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_locale: Option<String>,
        /// The Host app's version (the desktop's sidebar footer shows its own).
        /// Not a secret: the relay's device-sync listing carries it too.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_version: Option<String>,
    },
    /// Password login succeeded (Host → Controller, on the login room): a full
    /// session link + token so the Controller continues on the session path.
    LoginGranted {
        host_fingerprint: String,
        rendezvous_code: String,
        run_id: String,
        link_secret: String,
        token: String,
    },
    /// Result of the first-frame authentication attempt (OTP or session).
    AuthResult {
        ok: bool,
        run_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// The single bound run's metadata (scoped run list — one run in v1).
    /// `workers`: the conductor workers running now, each with its
    /// `conductor_run_id` — the desktop Dashboard's tree
    /// ([`FEATURE_RUN_LIST_WORKERS`]). Workers stay out of `runs`.
    RunList {
        runs: Vec<RunInfo>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        workers: Vec<RunInfo>,
    },
    /// The projects the Controller may create a new run in (kept for parity).
    ProjectList { projects: Vec<ProjectInfo> },
    /// Slash commands the Controller may offer in its composer palette.
    SlashCommandList { commands: Vec<SlashCommandInfo> },
    /// The user's saved prompt library (Settings → Prompt Templates), for the
    /// composer's "insert saved prompt" picker.
    SavedPromptList { prompts: Vec<SavedPromptInfo> },
    /// The desktop settings a Controller may edit ([`FEATURE_APP_SETTINGS`]:
    /// run defaults, AI & translation, usage & budget), key → stored value.
    /// Never a path, argument, account or secret.
    AppSettings {
        settings: std::collections::BTreeMap<String, String>,
    },
    /// Account lists + run-default settings for the web Settings screen
    /// ([`FEATURE_SETTINGS_MIRROR`]). Contains labels / counts only — no
    /// tokens, PATs or secrets of any kind.
    SettingsSnapshot(Box<crate::remote::settings_mirror::SettingsSnapshot>),
    /// Engine state + disk usage ([`FEATURE_ENGINES_STATUS`]).
    /// `path` is intentionally omitted — absolute paths never leave the Host.
    EnginesStatus {
        engines: Vec<EngineStatusWire>,
        disk: Vec<EngineDiskWire>,
    },
    /// The devices that receive this Host's notifications (Web Push), as the
    /// desktop's Devices list shows them — never an endpoint or its keys.
    Devices { devices: Vec<PushDeviceWire> },
    /// Engine + model options the Controller may offer in its selectors.
    EngineModelOptions {
        /// LEGACY: the curated alias table, duplicated host-side. No shipped
        /// controller renders it — both surfaces read the curated table from
        /// their own bundle — so it is kept only so an older client parsing this
        /// frame still finds the field it expects.
        engines: Vec<EngineOption>,
        /// Models DISCOVERED from the account (Agent SDK `supportedModels()`),
        /// which only the Host can know. The controller merges these with its
        /// curated table exactly as the desktop composer does, so the two
        /// selectors offer the same list.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        claude_models: Vec<DiscoveredModel>,
        /// Models discovered from `codex debug models`. Authoritative when
        /// non-empty: it REPLACES the curated Codex list.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        codex_models: Vec<DiscoveredModel>,
        /// Managed Claude accounts the Controller may switch a run to, mirroring
        /// the desktop run-settings menu. Empty when none are configured.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        claude_accounts: Vec<ClaudeAccountChoice>,
    },
    /// A bounded listing of files under the bound run's project path (for
    /// @mention completion in the controller composer).
    ProjectFileList {
        run_id: String,
        files: Vec<String>,
        /// Every directory reached by the same walk (empty ones too), relative
        /// to the project root. Absent from an older Host.
        #[serde(default)]
        dirs: Vec<String>,
        /// Git working-tree status per path (`M`/`A`/`D`/`R`/`?`). Present
        /// only when the Host advertises [`FEATURE_FILE_GIT_STATUS`] and the
        /// project is inside a git repository. Absent paths are unmodified.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file_git_status: Option<std::collections::HashMap<String, String>>,
    },
    /// One file a `read_project_file` asked for (host feature `file_read`),
    /// matched to it by `request_id`. Exactly one of `content` (text),
    /// `data_base64` (image) or `error` (a short code) is set; a `binary` file
    /// carries neither.
    ProjectFile {
        /// Empty for a project-scoped read (`project_id` set instead).
        run_id: String,
        /// A project-scoped read (a note / todo link, host feature `items_v2`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_id: Option<String>,
        request_id: String,
        /// The path as asked.
        path: String,
        /// Relative to the run's working directory, once resolved.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rel_path: Option<String>,
        #[serde(default)]
        size: u64,
        /// `text` | `image` | `binary`.
        file_kind: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<String>,
        #[serde(default)]
        truncated: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data_base64: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Subscription plan-usage badges (Claude + Codex), mirrored from the desktop
    /// `BudgetBadge`. Each field is a serialized `stats::BudgetStatus` (or null
    /// when unavailable). Pushed on pairing and after each turn finishes.
    PlanUsage {
        /// Usage for the ONE account the focused run uses. Kept for controllers
        /// built before `claude_accounts` existed; newer ones prefer that list.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        claude: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        codex: Option<serde_json::Value>,
        /// Label of the Claude account the focused run is using (so the
        /// controller shows WHICH account the utilization belongs to). None for
        /// a global/legacy run with no managed account.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        claude_account: Option<String>,
        /// Every managed Claude account with its own usage — desktop
        /// `BudgetBadge` parity, which renders one row per account. Empty when
        /// no accounts are configured (the legacy single-snapshot setup), in
        /// which case `claude` above is the whole story.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        claude_accounts: Vec<ClaudeAccountUsage>,
        /// Every managed Codex account with its own usage. Empty when no Codex
        /// accounts are configured (global `~/.codex` path). Requires
        /// [`FEATURE_CODEX_ACCOUNTS`]; older controllers ignore it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        codex_accounts: Vec<CodexAccountUsage>,
        /// Both windows (5h + weekly) of the `claude` snapshot above. Older
        /// controllers ignore it and keep reading `claude`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        claude_windows: Option<serde_json::Value>,
        /// Both windows of the Codex snapshot (serialized
        /// `stats::PlanWindowsStatus`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        codex_windows: Option<serde_json::Value>,
        /// True when the Host started a fresh probe for this request: another
        /// `plan_usage` follows once it finishes (with this false/absent).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        refreshing: bool,
    },
    /// The bound run's engine, the model its next spawn uses, its permission
    /// mode and model pin. Pushed on pairing (initial snapshot) and whenever
    /// either surface changes the mode or the pin, so the controller's composer
    /// mirrors the desktop exactly (realtime, both ways).
    RunMeta {
        run_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        engine: Option<String>,
        /// The model the run's next spawn uses: its pin, else the Settings
        /// model for its engine (absent: the engine's own default).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        permission_mode: Option<String>,
        /// The run's model pin ([`FEATURE_SETTINGS_DRIVEN_RUNS`]): `Some("")`
        /// = unpinned (follows Settings), `None` = not reported.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_pin: Option<String>,
        /// The managed Claude account the run last ran on (display only — every
        /// spawn uses the default account). `Some("")` means the global
        /// `~/.claude`, `None` means "not reported".
        #[serde(default, skip_serializing_if = "Option::is_none")]
        claude_account_id: Option<String>,
        /// The managed Codex account the run last ran on (display only). `Some("")`
        /// means the global `~/.codex`, `None` means "not reported".
        #[serde(default, skip_serializing_if = "Option::is_none")]
        codex_account_id: Option<String>,
        /// Settings' `default_engine` (feature `pre_start_engine`): the engine
        /// Settings prefers for new runs. The web uses it to highlight the
        /// default side of the engine toggle.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default_engine: Option<String>,
        /// Settings model for the run's engine (feature `pre_start_engine`):
        /// `claude_model` or `codex_model` from Settings. `""` = let the CLI
        /// pick its own default.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default_model: Option<String>,
        /// Tools allowed for the run's project — the same list the desktop's
        /// `toolPermissions` store exposes as `allowedTools`. Read-only on
        /// the web (`ToolPermOp::Allow` is `desktop_only`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allowed_tools: Option<Vec<String>>,
    },
    // ---- MCP servers ([`FEATURE_MCP_ADMIN`]) ----
    /// The MCP screen: user servers (env / header key names and whether a
    /// value is stored — never a value), the built-ins' switches and whether
    /// Google is set up. See [`crate::remote::mcp_admin::McpServersInfo`].
    McpServers(Box<crate::remote::mcp_admin::McpServersInfo>),
    /// How a `mcp_server_test` went; `message` has every secret masked, and is
    /// absent when it could not be masked safely.
    McpTestResult {
        item_id: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    // ---- Project administration ([`FEATURE_PROJECT_ADMIN`]) ----
    /// A project's settings beyond its switches (Overview, board, groups,
    /// conflicts, warnings, tool permissions); see
    /// [`crate::remote::projects_admin::ProjectSettingsInfo`].
    ProjectSettings(Box<crate::remote::projects_admin::ProjectSettingsInfo>),
    /// What `project_detect` found in a typed folder (the Add Project dialog).
    ProjectDetected(crate::remote::projects_admin::ProjectDetectedInfo),
    // ---- Skills & Rules library ([`FEATURE_SKILLS_RULES`]) ----
    /// One kind's items, groups and memberships (`library_list`, and after
    /// every library write).
    Library(Box<crate::remote::library::LibraryInfo>),
    /// One item's markdown and (a skill's) extra files (`library_get`).
    LibraryItem(Box<crate::remote::library::LibraryItemContent>),
    /// What an apply / re-apply / member change did, matched by `command_id`.
    LibraryOutcome(crate::remote::library::LibraryOutcome),
    /// A skill file's text (`skill_file_read`).
    SkillFile(crate::remote::library::SkillFileContent),
    /// An export to save in the browser (`library_export`), matched by `command_id`.
    LibraryExport(crate::remote::library::LibraryExport),
    /// A group's members, in order (`library_group_members_get`).
    LibraryGroupMembers {
        item_kind: String,
        group_id: String,
        item_ids: Vec<String>,
    },
    // ---- Data features ([`FEATURE_DATA`]) ----
    /// Every todo (the Controller filters by project / done locally).
    TodoList { todos: Vec<TodoInfo> },
    /// The Focus settings ([`FEATURE_FOCUS`]), as stored (normalised).
    FocusSettings { settings: serde_json::Value },
    /// The other online Devdy desktops a pull can come from ([`FEATURE_DEVICE_SYNC`]),
    /// whether this Host remembers each one's key (never the key), and the last pull here.
    /// `ok: false` carries a short `error` code only.
    DeviceSyncDevices {
        ok: bool,
        devices: Vec<crate::remote::device_sync::DeviceSyncDeviceWire>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last: Option<crate::device_sync::commands::LastSync>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Progress of a `device_sync_analyze` / `device_sync_apply` ([`FEATURE_DEVICE_SYNC`]),
    /// matched by `request_id`.
    DeviceSyncProgress {
        request_id: String,
        /// `connecting` | `auth` | `downloading` | `analyzing` | `applying` | `done`.
        phase: String,
        received: u64,
        total: u64,
    },
    /// The end of a `device_sync_analyze` (`op: analyze`, the `plan`) or `device_sync_apply`
    /// (`op: apply`, the `report`) ([`FEATURE_DEVICE_SYNC`]); else a short `error` code.
    DeviceSyncResult {
        request_id: String,
        op: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plan: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        report: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// The answer to a `focus_ai_suggest` ([`FEATURE_FOCUS_AI`]), matched by
    /// `request_id`: the suggestion when `ok`, else a short `error` code.
    FocusAiResult {
        request_id: String,
        /// `suggest`.
        ai_kind: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Notes matching a `note_list` / `note_search`, echoing the filter so the
    /// Controller can drop a stale reply. Title + a short preview only; the
    /// editor fetches the full note with `note_get`.
    NoteList {
        notes: Vec<NoteSummary>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
    },
    /// What is switched on for one project. Names + on/off only: never an MCP
    /// command, URL, env / header key or value, a server's host / user, an
    /// account's login / email, or a token.
    ProjectToggles {
        project_id: String,
        mcp_servers: Vec<ToggleItem>,
        skills: Vec<ToggleItem>,
        rules: Vec<ToggleItem>,
        builtin_devdy: BuiltinToggle,
        /// Built-in `google` MCP server switch; absent from an older Host.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        builtin_google: Option<BuiltinToggle>,
        /// VPS servers (by label).
        #[serde(default)]
        servers: Vec<ToggleItem>,
        #[serde(default)]
        github_accounts: Vec<AccountToggle>,
        #[serde(default)]
        gitlab_accounts: Vec<AccountToggle>,
        #[serde(default)]
        aws_accounts: Vec<AccountToggle>,
        #[serde(default)]
        azure_accounts: Vec<AccountToggle>,
        #[serde(default)]
        cloudflare_accounts: Vec<AccountToggle>,
    },
    /// The desktop's look (Settings → Appearance) so the Controller renders
    /// with the same palette. Pushed on pairing and again whenever one of
    /// [`crate::remote::forwarder::APPEARANCE_SETTING_KEYS`] changes.
    ///
    /// Everything after `color_theme` was added later: an older Controller
    /// ignores it, and a Controller that gets no `tone` treats the Host as one
    /// that only mirrors light / dark.
    Appearance {
        /// `light` / `dark` / `system` / `schedule` (an older Controller shows
        /// `schedule` as `system`).
        theme: String,
        /// The named palette (`default`, …).
        color_theme: String,
        /// Tahoe tone: `cool` / `neutral` / `paper`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tone: Option<String>,
        /// Softness step, -2 (crisp) ..= 2 (soft).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        softness: Option<i8>,
        /// Increase contrast: `system` / `on` / `off`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        contrast: Option<String>,
        /// The time-of-day slots `theme: schedule` follows (the stored
        /// `appearance_schedule` array, as is; the Controller validates it).
        /// Absent when none is stored or it is not an array.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schedule: Option<serde_json::Value>,
        /// Reduce transparency: `system` / `on` / `off`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reduce_transparency: Option<String>,
    },
    /// One full note (`note_get`).
    Note { note: NoteInfo },
    // ---- Web Push ([`FEATURE_PUSH`]) ----
    /// What the Controller needs to subscribe: the VAPID public key (base64url,
    /// the browser's `applicationServerKey`), whether the endpoint it asked
    /// about is subscribed, and which kinds the desktop has switched on.
    PushConfig {
        vapid_public_key: String,
        subscribed: bool,
        events: crate::remote::push::coalesce::PushEvents,
        /// This device's own switches (`push_events_set`); a kind is sent only
        /// when both these and the desktop's `events` have it on. Absent when
        /// the endpoint is not subscribed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device_events: Option<crate::remote::push::coalesce::PushEvents>,
    },
    // ---- Liveness notices (host feature `"attention"`) ----
    /// A watchdog liveness notice for a run. `active: false` = clear the notice
    /// for `key`; the other fields are absent on a clear.
    RunAttention {
        run_id: String,
        key: String,
        active: bool,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            rename = "notice_kind"
        )]
        kind: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        params: Option<serde_json::Value>,
    },
    // ---- Dashboard ([`FEATURE_DASHBOARD`]) ----
    // Dashboard reuses RunList + PlanUsage; no extra variant needed.

    // ---- Background processes ([`FEATURE_PROCESSES`]) ----
    /// Non-infra background processes tracked by Devdy. Pushed on
    /// `list_processes` and after a `kill_process` / `kill_pid` / `cleanup_leftovers`.
    ProcessList {
        entries: Vec<RemoteProcEntry>,
        /// Aggregate CPU (% summed across all non-infra entries), oldest first (~12 samples).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        cpu_history: Vec<f32>,
        /// Aggregate RSS (KiB summed), oldest first (~12 samples).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        rss_history: Vec<u64>,
        /// Machine total RAM (KiB). Absent from older hosts (G8, additive).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sys_mem_total: Option<u64>,
        /// Logical CPU core count. Absent from older hosts (additive).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sys_cpu_count: Option<u32>,
        /// Events per minute summed over the live runs, oldest first — the
        /// Dashboard's activity chart ([`FEATURE_RUN_MENU`]). Absent from
        /// older hosts.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        activity: Vec<u32>,
        /// What each live run is doing now (the desktop Dashboard's "now"
        /// line and running / quiet state), from the Host's in-memory run
        /// activity. Absent from older hosts.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        run_now: Vec<RunNowInfo>,
        /// Each live run's CPU / RAM (summed over its process tree) and
        /// context use — the desktop Dashboard's session gauges
        /// ([`FEATURE_RUN_METRICS`]). Numbers only. Absent from older hosts.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        run_metrics: Vec<RunMetricsInfo>,
    },

    // ---- My PRs ([`FEATURE_MY_PRS`]) ----
    /// The open PRs the user authored, from the Host's cache. Pushed on
    /// `my_prs_list` and after every fetch.
    MyPrs {
        items: Vec<crate::my_prs::MyPrItem>,
        /// When the list was fetched; None before the first fetch.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fetched_at: Option<String>,
        /// A fetch is running; a fresh `my_prs` follows when it ends.
        #[serde(default)]
        refreshing: bool,
        /// Labels of the accounts whose fetch failed (error text never sent).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        failed_accounts: Vec<String>,
        /// A short error code (never the provider's error text).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    // ---- PR inbox ([`FEATURE_PR`]) ----
    /// The PRs waiting for the user's review (the desktop PR Inbox), from the
    /// Host's inbox cache. Pushed on `pr_inbox_list` and after every fetch.
    PrInbox {
        items: Vec<PrInboxInfo>,
        /// When the list was fetched from GitHub; None before the first fetch.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fetched_at: Option<String>,
        /// A fetch is running; a fresh `pr_inbox` follows when it ends.
        #[serde(default)]
        refreshing: bool,
        /// Labels of the accounts whose fetch failed (their PRs may be missing).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        failed_accounts: Vec<String>,
        /// The last fetch failed (a short code, never the error text).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        /// PRs already reviewed with another of the user's accounts, kept out
        /// of `items` (the phone never shows them); the web desktop layout
        /// shows them on request, like the desktop's "hide reviewed elsewhere"
        /// switch ([`FEATURE_PR_REVIEWED_ELSEWHERE`]). Absent when empty.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        reviewed_elsewhere: Vec<PrInboxInfo>,
        /// The configured GitHub accounts, oldest first (labels and whether
        /// each can fetch — never an id or a token): the desktop's account
        /// chip count and colours ([`FEATURE_INBOX_SETTINGS`]). Absent when
        /// none is configured.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        accounts: Vec<GithubAccountWire>,
        /// The background check interval in minutes, 0 = off
        /// ([`FEATURE_INBOX_SETTINGS`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        poll_minutes: Option<u64>,
    },
    // ---- Conductor workers ([`FEATURE_CONDUCTOR_WORKERS`]) ----
    /// A conductor run's workers. Pushed on `conductor_workers_list` and
    /// whenever one of a listed conductor's workers changes status or starts /
    /// stops waiting on a permission prompt.
    ConductorWorkers {
        conductor_run_id: String,
        /// The concurrent-worker cap; None when the run has no conductor session.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_workers: Option<i64>,
        /// Newest activity first.
        workers: Vec<ConductorWorkerInfo>,
    },
    // ---- Delivery Radar ([`FEATURE_RADAR`]) ----
    /// Saved board snapshots for the requested projects. Sent in response to
    /// `radar_list`; snapshots are written by the desktop radar window.
    Radar {
        snapshots: Vec<RadarSnapshotWire>,
        /// Desktop done rules (stages, testers, hidden, hideUnassigned).
        /// Absent from older Hosts — the phone falls back to defaults.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        done_rules: Option<serde_json::Value>,
        /// Desktop classification thresholds (dueSoonDays, staleDays, milestoneLagPct).
        /// Absent from older Hosts.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thresholds: Option<serde_json::Value>,
        /// The projects the desktop radar covers: those with a linked GitHub
        /// Project board, and whether its Deadline field is mapped
        /// ([`FEATURE_RADAR_ACTIONS`]; absent from older Hosts).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        boards: Option<Vec<RadarBoardWire>>,
        /// `radar_refresh`: the projects whose GitHub fetch failed (id →
        /// message). Absent on a plain `radar_list`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        errors: Option<std::collections::BTreeMap<String, String>>,
    },
    // ---- GitHub Mentions ([`FEATURE_MENTIONS`]) ----
    /// The user's GitHub mentions from the Host's cache. Pushed on
    /// `mentions_list` and after every fetch.
    Mentions {
        items: Vec<MentionWire>,
        /// When the list was fetched; None before the first fetch.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fetched_at: Option<String>,
        /// A fetch is running; a fresh `mentions` follows when it ends.
        #[serde(default)]
        refreshing: bool,
        /// Labels of the accounts whose fetch failed.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        failed_accounts: Vec<String>,
        /// The last fetch failed (a short code, never the error text).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        /// Why each failed account failed, as a short code (never the error
        /// text, which may quote a provider answer) ([`FEATURE_INBOX_SETTINGS`]).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        account_errors: Vec<AccountErrorWire>,
        /// How many days back mentions are looked at ([`FEATURE_INBOX_SETTINGS`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lookback_days: Option<i64>,
        /// The background AI sorting is on ([`FEATURE_INBOX_SETTINGS`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ai_triage: Option<bool>,
    },
    /// A configurable inbox prompt as its editor shows it: the linked saved
    /// prompt (if any) and the custom text (the default when none is saved).
    /// Pushed on `pr_prompt_get` / `mention_prompt_get` and after a save
    /// ([`FEATURE_INBOX_SETTINGS`]).
    InboxPrompt {
        /// `review` | `rereview` (PR inbox) | `check` (mentions).
        prompt_kind: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        saved_prompt_id: Option<String>,
        prompt: String,
    },
    /// The muted mention threads / repos ("Not interested"), newest first.
    /// Pushed on `mention_mutes_list` and after `mention_mute` /
    /// `mention_unmute` ([`FEATURE_MENTION_ACTIONS`]).
    MentionMutes { mutes: Vec<MentionMuteWire> },
    // ---- Slack Threads ([`FEATURE_SLACK`]) ----
    /// The Slack threads list; pushed on `slack_threads_list`.
    SlackThreadList {
        threads: Vec<SlackThreadSummaryWire>,
        /// The search the list answers ([`FEATURE_SLACK_PARITY`]); absent = all.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
    },
    /// One Slack thread's full detail; pushed on `slack_thread_get`.
    SlackThreadDetail {
        thread: Option<SlackThreadDetailWire>,
    },
    /// A thread's fetch / translate job moved on ([`FEATURE_SLACK_LIVE`]):
    /// pushed as the desktop's `slack-threads://progress` event fires.
    SlackThreadProgress { progress: SlackProgressWire },
    /// A thread was deleted on the Host ([`FEATURE_SLACK_LIVE`]).
    SlackThreadRemoved { id: String },
    /// The Slack users marked as customers ([`FEATURE_SLACK_PARITY`]); pushed
    /// on `slack_customers_list` and after every mark / unmark.
    SlackCustomers { customers: Vec<SlackCustomerWire> },
    /// Whether a Slack token is set up ([`FEATURE_SLACK_PARITY`]): `ok` |
    /// `none` | `multiple`. Pushed on `slack_token_status`; never the token
    /// or where it lives.
    SlackTokenStatus {
        state: String,
        /// Whether a Discord bot token is set up ([`FEATURE_DISCORD_THREADS`]);
        /// `state` is about Slack only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        discord_token: Option<bool>,
    },
    /// A reply draft translated into English ([`FEATURE_SLACK_PARITY`]),
    /// answering the `slack_reply_translate` with this `client_msg_id`:
    /// either `text` or a short `error_code`.
    SlackReplyTranslation {
        client_msg_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_code: Option<String>,
    },
    /// One downloaded Slack image of a thread, base64 ([`FEATURE_SLACK_FILES`]),
    /// answering `slack_file_get`. Read from the Host's own copy: the Slack
    /// token and the file's private URL never leave the Host.
    SlackFileData {
        file_id: String,
        mime: String,
        data: String,
    },
    // ---- Linked sessions ([`FEATURE_LINKED_SESSIONS`]) ----
    /// The sessions linked to one Slack thread / note / todo; pushed on
    /// `linked_runs_list` and after every link change made from the Controller.
    LinkedRuns {
        /// `slack` | `note` | `todo`.
        link_kind: String,
        item_id: String,
        runs: Vec<LinkedRunWire>,
    },
    // ---- Session menu / Dashboard History ([`FEATURE_RUN_MENU`]) ----
    /// One page of the Dashboard's History (`run_history_list`), the desktop's
    /// `list_run_history` rows as they are (camelCase, as the shared view
    /// reads them). Sent just before the command's ack, which it names.
    RunHistoryPage {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command_id: Option<String>,
        rows: Vec<crate::runs::run_history::HistoryRun>,
    },
    /// The runs `runs_mark_all_seen` marked read (what its Undo restores).
    RunsMarkedSeen {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command_id: Option<String>,
        run_ids: Vec<String>,
    },
    /// A run's own log file (`run_log_read`): its path (home shown as `~`) and
    /// at most the last [`crate::remote::run_menu::LOG_READ_MAX`] bytes.
    RunLog {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command_id: Option<String>,
        run_id: String,
        /// None when the run has no log yet.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        #[serde(default)]
        text: String,
        /// The file's full size in bytes.
        #[serde(default)]
        size: u64,
        /// Only the end of the file is in `text`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        truncated: bool,
    },
    /// The repos of a project a pasted issue / PR link may name
    /// (`run_fetch_repos`, [`FEATURE_RUN_FETCH`]): what the desktop's fetch
    /// panel matches a URL against. Sent just before the command's ack.
    FetchRepos {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command_id: Option<String>,
        project_id: String,
        repos: Vec<FetchRepo>,
    },
    /// The sessions a crash / power loss interrupted ([`FEATURE_RUN_RECOVERY`]):
    /// the answer to `interrupted_runs_list` (sent just before its ack), and
    /// pushed without a `command_id` whenever the interrupted set changes.
    InterruptedRuns {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command_id: Option<String>,
        runs: Vec<InterruptedRunWire>,
    },
    /// What `interrupted_runs_resume` did, one outcome per run (sent just
    /// before its ack, whose `count` is the number resumed).
    InterruptedResumed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command_id: Option<String>,
        results: Vec<InterruptedResumeWire>,
    },
    /// What one session is linked to — Slack threads, notes, todos (the
    /// desktop RunView's header menus); pushed on `run_links_list` and after a
    /// `linked_run_link` ([`FEATURE_RUN_LINKS`]). A kind the Controller did
    /// not negotiate (`slack_threads` / `data`) stays empty.
    RunLinks {
        run_id: String,
        threads: Vec<SlackThreadSummaryWire>,
        items: Vec<RunLinkedItemWire>,
    },
    /// The full output of one tool call, read back from the run log
    /// (`run_tool_result`, [`FEATURE_TOOL_RESULT`]). `error`: `not_found` |
    /// `failed` (no detail).
    ToolResult {
        run_id: String,
        tool_use_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        /// The Host cut it to its size cap.
        #[serde(default)]
        truncated: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Every user prompt of a run's log, oldest first (`run_prompt_index`,
    /// [`FEATURE_PROMPT_INDEX`]). `log_id` / `end` are the log the scan read
    /// (as on a [`StreamPayload::HistoryPage`]); `truncated` when the run has
    /// more than [`crate::remote::prompt_index::MAX_PROMPTS`] prompts (the
    /// newest are kept).
    PromptIndex {
        run_id: String,
        prompts: Vec<PromptIndexEntry>,
        log_id: String,
        end: u64,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        truncated: bool,
    },
}

/// A note / todo linked to a session, as the Controller sees it (the desktop's
/// `RunLinkedItem`). `text` is the note body / todo text, cut to
/// [`RUN_LINK_TEXT_MAX`] characters: the menus show a line of it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RunLinkedItemWire {
    /// `note` | `todo`.
    pub kind: String,
    pub id: String,
    /// A note's own title ('' when none); '' for a todo.
    pub title: String,
    pub text: String,
    pub done: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub linked_at: String,
}

/// How much of a linked note / todo's text a [`RunLinkedItemWire`] carries.
pub const RUN_LINK_TEXT_MAX: usize = 400;

/// One worker of a conductor as the Controller sees it. Run metadata only —
/// never the conductor's bearer token, instructions or prompt.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ConductorWorkerInfo {
    /// The worker's run id (openable like any run).
    pub id: String,
    /// The role the conductor gave it (`reviewer`, `worker` …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_label: Option<String>,
    /// The run title without its `[role]` prefix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// `running` | `idle` | `failed` | `cancelled` | `interrupted`.
    pub status: String,
    /// The raw run status (`done`, `error`, `fetched` …).
    pub run_status: String,
    /// Blocked on a permission prompt nobody answered yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub awaiting_permission: bool,
    pub engine: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at: Option<String>,
    pub project_id: String,
}

/// A paired device in [`StreamPayload::Devices`]: label and times only.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PushDeviceWire {
    pub id: String,
    pub label: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_ok_at: Option<String>,
}

/// A project the Delivery Radar covers (it has a linked GitHub Project board).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RadarBoardWire {
    pub project_id: String,
    /// The board's Deadline field is mapped (else the radar has no deadlines
    /// for this project and says so).
    pub deadline_mapped: bool,
}

/// One Delivery Radar board snapshot as the Controller sees it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RadarSnapshotWire {
    pub project_id: String,
    /// The camelCase `MilestoneBoard` JSON value.
    pub board: serde_json::Value,
    /// Epoch milliseconds when the board was last saved.
    pub saved_at: i64,
}

/// One child process inside a [`RemoteProcEntry`].
///
/// Command lines are redacted (secrets masked) and truncated to ~200 chars
/// before leaving the Host (SEC-013).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RemoteChildProc {
    pub pid: u32,
    pub ppid: u32,
    /// Command line for display: argv[0] reduced to its file name, home
    /// directories shown as `~`, secrets masked, truncated to 200 bytes.
    pub command: String,
    pub cpu: f32,
    pub rss_kb: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    pub is_root: bool,
}

/// One background process entry as the Controller sees it.
///
/// Only non-infra entries are included. No raw env vars or full file paths
/// leave the Host; command lines are redacted and truncated (SEC-013).
/// One live run's current activity in a [`StreamPayload::ProcessList`]. Tool
/// summaries are the desktop's (well-known fields only, sanitized, truncated).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RunNowInfo {
    pub run_id: String,
    /// The tool running now, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_tool: Option<RunNowTool>,
    /// The latest tool call, finished or not (shown when none is running).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tool: Option<RunNowTool>,
    /// RFC 3339 time of the run's last stream event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_event_at: Option<String>,
}

/// One live run's resource use and context window in a
/// [`StreamPayload::ProcessList`] ([`FEATURE_RUN_METRICS`]): numbers only, as
/// the desktop's runtime snapshot computes them.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RunMetricsInfo {
    pub run_id: String,
    /// CPU % summed over the run's live process tree (0 when unknown).
    pub cpu: f64,
    /// Resident memory in bytes summed over the run's process tree.
    pub rss_bytes: u64,
    /// Tokens in the context window now (0 = just compacted); None before
    /// any usage was seen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_used: Option<u64>,
    /// The run's context-window limit (model table + the user's override).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_limit: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RunNowTool {
    pub name: String,
    pub summary: String,
    pub started_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RemoteProcEntry {
    /// Devdy entry id — the only key `kill_process` accepts.
    pub id: String,
    /// Human-readable label (run title if a Run, otherwise the spec label).
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    /// Root process pid (the entry's own pid, not a child).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    pub uptime_secs: u64,
    /// `"active"` | `"leftover"` | `"orphan"` (matches [`crate::procs::ProcState`] wire).
    pub state: String,
    // ---- extended fields (additive; older Controllers ignore them) ----
    /// Serialised [`crate::procs::ProcKind`] (snake_case).
    pub kind: String,
    /// Aggregate CPU (% per core, summed across all child processes).
    pub cpu: f32,
    /// Aggregate RSS in KiB.
    pub rss_kb: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    /// Child processes (redacted command lines, truncated to 200 chars).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub processes: Vec<RemoteChildProc>,
}

/// A pending reviewer (user or team) on a PR — G12 wire type.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RequestedReviewerWire {
    pub login_or_slug: String,
    /// `"user"` | `"team"`
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
}

/// One of the user's accounts asked to review the PR — G12 wire type.
/// Label only: account ids are internal to the Host and must not leave it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReviewerAccountWire {
    pub account_label: String,
}

/// One PR of the inbox as the Controller sees it. No account ids or repo ids:
/// the phone names a PR by `key` and the Host resolves the rest from its own
/// cache, so it can only review what the inbox actually lists.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PrInboxInfo {
    /// `owner/repo#number` — what `pr_review_*` send back as `item_id`.
    pub key: String,
    pub owner: String,
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub html_url: String,
    pub author_login: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_avatar_url: Option<String>,
    pub author_is_bot: bool,
    pub draft: bool,
    pub labels: Vec<String>,
    pub updated_at: String,
    /// A Devdy project has this repo: the PR can be reviewed.
    pub mapped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    /// The account asked to review (the one the review runs as).
    pub account_label: String,
    /// The PR's review session, if one exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_run_status: Option<String>,
    /// New commits landed after that review fetched the PR.
    pub updated_since_review: bool,
    // ---- G12 fields (absent from older serialisations) ----
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_decision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additions: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deletions: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_reviewers: Option<Vec<RequestedReviewerWire>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_accounts: Option<Vec<ReviewerAccountWire>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_elsewhere_by: Option<String>,
}

/// A configured GitHub account as the Controller sees it: its label and
/// whether it can fetch (a validated login and a stored token). Never the id,
/// the login or the token itself.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GithubAccountWire {
    pub label: String,
    pub usable: bool,
}

/// Why one account's fetch failed, as a short code (`auth` | `forbidden` |
/// `rate_limited` | `timeout` | `network` | `failed`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AccountErrorWire {
    pub account_label: String,
    pub code: String,
}

/// One muted mention thread / repo as the Controller sees it. `target` is
/// the mention key (thread) or `owner/repo` (repo), both already on the wire.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MentionMuteWire {
    /// `thread` | `repo`.
    pub scope: String,
    pub target: String,
    /// `owner/repo#N title` or `owner/repo`.
    pub label: String,
    pub muted_at: String,
}

/// One GitHub mention as the Controller sees it (no account / repo ids).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MentionWire {
    /// `{account_id}:{thread_id}` — what `mention_check_start` / `mention_dismiss` send back as `item_id`.
    pub key: String,
    pub account_label: String,
    pub account_login: String,
    /// `PullRequest` | `Issue` | `Discussion`
    pub kind: String,
    pub owner: String,
    pub repo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u64>,
    pub title: String,
    pub html_url: String,
    pub updated_at: String,
    /// `reply` | `fyi` | `done`
    pub category: String,
    pub answered: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    /// The "Check with AI" session for this mention, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_run_status: Option<String>,
    /// Snippet of the trigger comment body, for preview.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_login: Option<String>,
    /// `open` | `closed` | `merged`
    pub state: String,
    // ---- G14 fields (absent from older serialisations) ----
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unread: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triage_pending: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newer_comments: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// G14: URL of the trigger comment so the web can open the anchor directly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_url: Option<String>,
    /// Avatar of the comment's author (a public GitHub URL).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_avatar_url: Option<String>,
    /// When the trigger comment was written (the card's time, the stale flag
    /// and the Needs reply / FYI order); absent without a trigger.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mentioned_at: Option<String>,
    /// When the user answered (the Done tab's order).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<String>,
}

/// A session linked to a Slack thread / note / todo, as the Controller sees it:
/// run metadata only (the desktop's `SessionLink`) — never a path, prompt,
/// env or account.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LinkedRunWire {
    pub run_id: String,
    /// The run's current project.
    pub project_id: String,
    /// `manual` | `picker` | `created_from_thread` | `created_from_item` | `captured`.
    pub source: String,
    pub linked_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// `session` | `analyze_issue` | `review_pr`.
    pub run_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_number: Option<i64>,
    /// `fetched` | `running` | `done` | `failed` | `cancelled` | `interrupted`.
    pub status: String,
    pub engine: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at: Option<String>,
}

/// One Slack thread as the Controller sees it (a subset of `SlackThreadSummary`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlackThreadSummaryWire {
    pub id: String,
    /// [`FEATURE_DISCORD_THREADS`]; absent (an older Host) = from `thread_url`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<crate::slack_threads::provider::Provider>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    pub preview: String,
    pub fetch_status: String,
    pub new_count: i64,
    pub reply_count: i64,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<String>,
    // ---- P23 (all optional: an older Controller ignores them) ----
    /// The title was set in Devdy (kept on refresh).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub title_custom: bool,
    /// The canonical Slack link of the thread ("Open in Slack").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reply_at: Option<String>,
    /// Most recent senders first, at most three.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub participants: Vec<SlackParticipantWire>,
    /// Distinct senders in the whole thread.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub participant_count: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_author: Option<String>,
    /// First line of the newest message, plain text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_text: Option<String>,
    /// The newest message is the user's own; absent when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_by_me: Option<bool>,
    // ---- [`FEATURE_SLACK_PARITY`] (all optional) ----
    /// `acme.slack.com`, for `<#C…>` channel links.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_domain: Option<String>,
    /// The Slack workspace id (customers are per workspace).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
    /// Why the last job failed: a short code …
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetch_error_code: Option<String>,
    /// … and its English detail (never a token).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetch_error: Option<String>,
    /// Warning codes the last job left.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// An old snapshot not re-fetched from Slack yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy: bool,
    /// Linked sessions whose run still exists.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub linked_run_count: i64,
    /// Messages `slack_translate_thread` would translate
    /// ([`FEATURE_SLACK_ACCOUNTS`]); absent = none.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub untranslated_count: i64,
}

/// One sender on a Slack thread row.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlackParticipantWire {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    pub name: String,
    /// Public https Slack CDN URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_bot: bool,
}

/// One Slack message as the Controller sees it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlackMessageWire {
    pub ts: String,
    pub author_name: String,
    /// Translated text when available, otherwise the raw text (Slack mrkdwn).
    pub text: String,
    pub posted_at: String,
    pub is_bot: bool,
    // ---- P23 (all optional: an older Controller ignores them) ----
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    /// Public https Slack CDN URL of the sender's avatar / bot icon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    /// The original text, only when `text` is a translation of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_original: Option<String>,
    /// Slack subtype (`tombstone` = a deleted parent kept for its replies).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtype: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub edited: bool,
    /// File metadata only — never the bytes, a local path or a private URL.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<SlackFileWire>,
    // ---- [`FEATURE_SLACK_PARITY`] (all optional) ----
    /// `pending` | `done` | `skipped` | `error`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translate_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translate_error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<SlackReactionWire>,
}

/// One reaction chip of a Slack message.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlackReactionWire {
    pub name: String,
    pub count: i64,
}

/// A Slack job's progress, as the desktop's `slack-threads://progress`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlackProgressWire {
    pub id: String,
    pub status: String,
    /// `queued` | `auth` | `messages` | `users` | `files` | `translate` | `done`.
    pub phase: String,
    pub done: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

/// A Slack user marked as a customer: the key only.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlackCustomerWire {
    pub team_id: String,
    pub user_id: String,
}

/// A file attached to a Slack message: metadata and its Slack permalink.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlackFileWire {
    pub name: String,
    pub size: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mimetype: Option<String>,
    /// The file's Slack page (needs the viewer's own Slack login).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permalink: Option<String>,
    // ---- [`FEATURE_SLACK_PARITY`] (all optional) ----
    /// Devdy's id of the file (what `slack_file_get` asks for).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filetype: Option<String>,
    /// `done` | `pending` | `error` | `too_large` | `unavailable`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_status: Option<String>,
    /// A downloaded image the Host can hand over (`slack_file_get`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_image: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<i64>,
}

/// A Slack user referenced by a thread (sender or `<@U…>` mention).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlackUserWire {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub real_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_bot: bool,
}

/// A Slack thread's full detail pushed by `slack_thread_get`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlackThreadDetailWire {
    #[serde(flatten)]
    pub summary: SlackThreadSummaryWire,
    pub messages: Vec<SlackMessageWire>,
    // ---- P23 (all optional) ----
    /// user id → user, for senders and `<@U…>` mentions.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub users: BTreeMap<String, SlackUserWire>,
    /// channel id → name (without '#'), for `<#C…>` mentions.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub channels: BTreeMap<String, String>,
    /// The Slack user behind the workspace token ("you").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub self_user_id: Option<String>,
    /// A legacy snapshot's old markdown, while it has no fetched messages
    /// ([`FEATURE_SLACK_PARITY`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_content: Option<String>,
}

/// One todo as the Controller sees it. Of the Focus fields only what the web
/// Todos list needs for its lateness (status, priority, estimate, snooze, the
/// effective due moment) — no AI plan, no source.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TodoInfo {
    pub id: String,
    /// The full text: the first line is the title, the rest a note.
    pub text: String,
    pub done: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// Local `YYYY-MM-DD`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_time: Option<String>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    /// `todo` / `doing` / `waiting`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// 1 (high) … 3 (low).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate_min: Option<i64>,
    /// RFC3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snoozed_until: Option<String>,
    /// RFC3339 with the Host's offset: `due_date + due_time`, or the end of
    /// the working day without a time (Focus BR-03).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_due: Option<String>,
    /// Linked sessions whose run still exists.
    #[serde(default)]
    pub linked_run_count: i64,
}

/// One note (Markdown) as the Controller sees it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NoteInfo {
    pub id: String,
    pub title: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(default)]
    pub linked_run_count: i64,
}

/// One row of the note list: no full body.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NoteSummary {
    pub id: String,
    pub title: String,
    /// The start of the Markdown body (at most [`NOTE_PREVIEW_CHARS`] chars).
    pub preview: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(default)]
    pub linked_run_count: i64,
}

/// How much of a note body the list carries.
pub const NOTE_PREVIEW_CHARS: usize = 300;

/// A skill / rule / MCP server switch for one project.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToggleItem {
    pub id: String,
    pub name: String,
    pub enabled: bool,
}

/// One git / cloud account as a project switch: `enabled` when the project
/// may use it, `is_default` for the project's default account of that kind.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AccountToggle {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    #[serde(default)]
    pub is_default: bool,
}

/// The built-in `devdy` MCP server switch. `global` is true while the setting
/// is app-wide (it is today): flipping it affects every project.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BuiltinToggle {
    pub enabled: bool,
    pub global: bool,
}

/// One managed Claude account offered in the Controller's run-settings menu.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaudeAccountChoice {
    pub id: String,
    pub label: String,
    pub is_default: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
}

/// A model discovered from the account rather than from the curated alias table.
/// Mirrors `commands::models::ModelOption` and the controller's `FetchedModel`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredModel {
    pub value: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// One managed Claude account's plan utilization, mirroring a desktop
/// `BudgetBadge` row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaudeAccountUsage {
    pub id: String,
    /// Human label the Owner gave the account.
    pub label: String,
    /// Whether this is the account the focused run actually executes with, so
    /// the controller can mark the row that matters right now.
    pub active: bool,
    /// Serialized `stats::BudgetStatus`, or null when no snapshot exists yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<serde_json::Value>,
    /// Both windows (5h + weekly) of this account — serialized
    /// `stats::PlanWindowsStatus`. Absent from an older Host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<serde_json::Value>,
}

/// One managed Codex account's plan utilization — same shape as
/// [`ClaudeAccountUsage`] for rendering parity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodexAccountUsage {
    pub id: String,
    pub label: String,
    pub active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<serde_json::Value>,
}

/// One console line inside a [`StreamPayload::OutputBatch`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputLine {
    pub line: String,
    #[serde(default)]
    pub is_stderr: bool,
}

/// Feature flag a Controller advertises to receive coalesced output batches.
pub const FEATURE_OUTPUT_BATCH: &str = "output_batch";

/// Feature flag (Host and Controller) for live partial-message text deltas:
/// the Host forwards the bound runs' main-thread `text_delta`s as synthetic
/// `stream_event`s (a `content_block_start` per text block, then deltas merged
/// per ~80 ms at the drain), only to a Controller that
/// advertised it. Droppable: shed first when the link backs up, never logged or
/// replayed; the complete `assistant` message that follows supersedes them.
pub const FEATURE_STREAM_DELTAS: &str = "stream_deltas";

/// Feature flag a Controller advertises to drive MORE than the run its link was
/// minted for: it can list every run, `open_run`/`close_run` to move between
/// them, and receives permission requests and status changes for ALL runs.
///
/// Gated because an older bundle renders exactly one run — handing it a prompt
/// for a run it cannot display would strand the user. Without this flag the Host
/// behaves exactly as it did before multi-run: one bound run, nothing else
/// forwarded. The trust boundary is unchanged either way (device approval,
/// SRS BR-005 v1.1) — this only controls what the client is able to render.
pub const FEATURE_MULTI_RUN: &str = "multi_run";

/// Feature flag a Controller advertises to manage todos, notes and per-project
/// switches (`todo_*`, `note_*`, `project_toggle*`). Without it those actions
/// are refused, so an older bundle sees exactly the pre-data Host.
pub const FEATURE_DATA: &str = "data";

/// Feature flag a Controller advertises to edit the Focus settings (working
/// hours & reminders: `focus_settings_get` / `focus_settings_set`, which also
/// need [`FEATURE_DATA`]). Focus reminder pushes do not depend on it.
pub const FEATURE_FOCUS: &str = "focus";

/// Feature flag a Controller advertises to manage Web Push (`push_*`). Without
/// it those actions are refused.
pub const FEATURE_PUSH: &str = "push";

/// Feature flag a Controller advertises to browse the PR inbox and start
/// reviews (`pr_*`). Without it those actions are refused.
pub const FEATURE_PR: &str = "pr";

/// What this Host advertises (no client flag needed) for a conductor's
/// workers: `conductor_workers_list`, `conductor_worker_cancel`,
/// `conductor_set_max_workers`, the `conductor_workers` push and
/// `permission_request.conductor_run_id`.
pub const FEATURE_CONDUCTOR_WORKERS: &str = "conductor_workers";

/// Feature flag: the Host exposes a compact read-only dashboard (running
/// sessions + quota). The Controller shows the Dashboard tab only when this is
/// present, since the tab reuses existing payloads and needs no new actions.
pub const FEATURE_DASHBOARD: &str = "dashboard";

/// What this Host advertises (no client flag needed) for the Dashboard's
/// session tree: `run_list.workers` (the live conductor workers, with
/// `RunInfo.conductor_run_id`) and `RunInfo.role`. Without it the web client
/// keeps the flat list (conductors only show their `worker_count`).
pub const FEATURE_RUN_LIST_WORKERS: &str = "run_list_workers";

/// What this Host advertises (no client flag needed) when its `process_list`
/// frame carries `run_metrics` (each live run's CPU, RAM and context use).
/// Without it the web Dashboard's session rows keep no gauges.
pub const FEATURE_RUN_METRICS: &str = "run_metrics";

/// Feature flag: the Host exposes the background-process list and accepts
/// `kill_process` (`list_processes`, `kill_process`). Without it those actions
/// are refused.
pub const FEATURE_PROCESSES: &str = "processes";

/// What this Host advertises (no client flag needed) for the Slack thread
/// actions beyond read / reply / refresh: `slack_thread_rename`,
/// `slack_thread_set_project`, `slack_thread_retranslate`, `slack_thread_add`
/// and `slack_thread_start_session`. An older Host refuses them, so the
/// phone hides them without it.
pub const FEATURE_SLACK_ACTIONS: &str = "slack_actions";

/// What this Host advertises (no client flag needed) for the richer process
/// list: per-process rows, history, `kill_pid` and `cleanup_leftovers` (with
/// `item_ids`). The phone hides those actions without it.
pub const FEATURE_PROCESSES_V2: &str = "processes_v2";

/// What this Host advertises (no client flag needed) for the sessions linked
/// to a Slack thread / note / todo: `linked_runs_list`, `linked_run_unlink`,
/// `item_start_session`, `slack_thread_start_session` with `draft`, and a
/// `client_msg_id` on `todo_add` / `note_add`. Slack targets still need the
/// Controller's `slack_threads` flag, notes / todos its `data` flag.
pub const FEATURE_LINKED_SESSIONS: &str = "linked_sessions";
/// What this Host advertises (no client flag needed) for the GitHub mention
/// actions beyond list / check / dismiss: `mention_mark_read`,
/// `mention_set_category`, `mention_mute`, `mention_unmute` and
/// `mention_mutes_list` (all under the client's `mentions` flag). An older
/// Host refuses them, so the web client hides them without it.
pub const FEATURE_MENTION_ACTIONS: &str = "mention_actions";

/// What this Host advertises (no client flag needed) when its `pr_inbox`
/// frame carries `reviewed_elsewhere`. Without it the web client hides the
/// "hide reviewed elsewhere" switch.
pub const FEATURE_PR_REVIEWED_ELSEWHERE: &str = "pr_reviewed_elsewhere";

/// What this Host advertises (no client flag needed) for the inbox settings
/// the desktop's Filter & display holds: `pr_inbox_set_poll`,
/// `pr_prompt_get` / `pr_prompt_set` (under the client's `pr` flag),
/// `mentions_set_lookback`, `mentions_set_ai_triage`, `mention_prompt_get` /
/// `mention_prompt_set` (under `mentions`), plus the account list, interval,
/// lookback, AI sorting and per-account error codes on the list frames and
/// the mention cards' times. Without it the web client hides those settings.
pub const FEATURE_INBOX_SETTINGS: &str = "inbox_settings";
/// What this Host advertises (no client flag needed; the actions stay under the
/// client's `run_actions` flag and need `multi_run`) for the desktop's session
/// menu and Dashboard History: `run_set_protected`, `run_refetch`,
/// `run_log_read`, `run_history_list`, `runs_mark_all_seen`,
/// `runs_mark_unread`, `runs_clear_all`, `RunInfo.web_url`, a `count` on the
/// `cleanup_leftovers` ack and `activity` on `process_list`. An older Host
/// refuses them, so the web client hides those items without it.
pub const FEATURE_RUN_MENU: &str = "run_menu";

/// What this Host advertises (no client flag needed) for the Slack window's
/// remaining parity: `slack_threads_list` with a `query`, `slack_thread_delete`,
/// `slack_reply_translate`, the customer actions, `slack_token_status`, and the
/// richer thread fields (errors, warnings, reactions, translate status, …).
pub const FEATURE_SLACK_PARITY: &str = "slack_parity";

/// What this Host advertises (no client flag needed) for `slack_file_get`: a
/// downloaded Slack image, size-limited, read from the Host's own copy.
pub const FEATURE_SLACK_FILES: &str = "slack_files";

/// Client flag: the Controller wants the Slack list / open thread / job
/// progress pushed as they change on the Host (as the desktop window's
/// `slack-threads://changed` / `progress` events). Needs [`FEATURE_SLACK`].
pub const FEATURE_SLACK_LIVE: &str = "slack_live";

/// What this Host advertises (no client flag needed) for the web Notes /
/// Todos parity: `run_id` on `todo_add` / `note_add` (a `captured` link to the
/// session it came from) and a project-scoped `read_project_file`
/// (`project_id` without `run_id`, for a note / todo's relative links).
pub const FEATURE_ITEMS_V2: &str = "items_v2";

/// What this Host advertises (no client flag needed) for the web Todos AI:
/// `todo_start_ai` (🚀 Start with AI) and `focus_ai_suggest` /
/// `focus_ai_cancel` (✨ Suggest, answered by a `focus_ai_result`). They are
/// Focus actions: the client must advertise `data` and `focus`.
pub const FEATURE_FOCUS_AI: &str = "focus_ai";
/// What this Host advertises (no client flag needed) for the Delivery Radar
/// beyond reading snapshots: `radar_refresh` (fetch the boards from GitHub
/// with the projects' own accounts) and `radar_settings_set` (the radar
/// settings, done-status rules and hidden members), and the `boards` list on
/// the `radar` frame. Still under the client's `radar` flag.
pub const FEATURE_RADAR_ACTIONS: &str = "radar_actions";

/// What this Host advertises (no client flag needed) for the desktop settings
/// a browser may edit (`app_settings_get` / `app_settings_set`: run defaults,
/// AI & translation, usage & budget), the saved prompt library
/// (`saved_prompt_add` / `_update` / `_delete`, `saved_prompts_reorder`) and
/// the paired devices (`devices_list`). See [`crate::remote::app_settings`].
pub const FEATURE_APP_SETTINGS: &str = "app_settings";

/// What this Host advertises (no client flag needed) when `kill_process`
/// takes `force` (SIGKILL at once, the desktop's Force kill).
pub const FEATURE_PROCESS_FORCE: &str = "process_force";

/// What this Host advertises when it answers `run_tool_result` (a tool call's
/// full output from the run log, the Bash panel's "full output").
pub const FEATURE_TOOL_RESULT: &str = "tool_result";

/// What this Host advertises when it takes `run_upload_file`: a file attached
/// in a Controller's composer, written under the project's `.devdy/uploads/`
/// and acked with its absolute path (the desktop attaches files by path).
pub const FEATURE_FILE_UPLOAD: &str = "file_upload";

/// What this Host advertises when it takes `linked_run_link` (link a picked
/// Slack thread / note / todo to a session) and `run_links_list` (a session's
/// linked items, answered with [`StreamPayload::RunLinks`]).
pub const FEATURE_RUN_LINKS: &str = "run_links";

/// What this Host advertises when a refused over-budget turn acks
/// `over_budget` and a turn may carry `override_budget` (the desktop's
/// "continue anyway" budget confirm).
pub const FEATURE_BUDGET_OVERRIDE: &str = "budget_override";

/// What this Host advertises (no client flag needed; the actions stay under the
/// client's `run_actions` flag and need `multi_run`) for the session rail's
/// "Fetch Issue / PR": `run_fetch_repos` (answered by a
/// [`StreamPayload::FetchRepos`]) and `run_fetch` (acked with the new run).
pub const FEATURE_RUN_FETCH: &str = "run_fetch";

/// Power-loss recovery: `interrupted_runs_list` (read budget),
/// `interrupted_runs_resume` / `interrupted_runs_dismiss` (command budget,
/// idempotent per `client_msg_id`), [`StreamPayload::InterruptedRuns`] /
/// [`StreamPayload::InterruptedResumed`]. Under the client's `run_actions`
/// flag and `multi_run`.
pub const FEATURE_RUN_RECOVERY: &str = "run_recovery";

/// What this Host advertises in `session_token.host_features`: the data
/// screens, the Inbox's `list_pending`, Always (`allow_always` /
/// `deny_always`) from a Controller, Web Push, the Focus settings and the PR
/// inbox, runs' read state (`seen_at` + `run_seen`), conductor workers, the
/// file viewer, history paging, run lifecycle actions, liveness notices,
/// engine handoff, the Delivery Radar, GitHub mentions, Slack threads, the
/// compact dashboard and background-process management (with the Slack thread
/// actions and the richer process list), linked sessions, the mention
/// actions, the PR inbox's reviewed-elsewhere list, the inbox settings,
/// the Slack window parity (with its images), the Notes / Todos extras,
/// the todo AI, the session menu / Dashboard History, the Delivery Radar's
/// refresh and settings, Force kill, the editable app settings, the
/// over-budget override, a session's linked items, file uploads, a tool
/// call's full output, project administration, Fetch Issue / PR, the
/// Skills & Rules library, the MCP servers, the Dashboard's worker tree,
/// a run's whole-session prompt index (with forward history pages),
/// Settings-driven runs (model pin only), Discord threads and the Slack
/// accounts.
pub const HOST_FEATURES: [&str; 57] = [
    "data",
    "inbox",
    "remember",
    "push",
    "focus",
    "pr",
    "seen",
    FEATURE_CONDUCTOR_WORKERS,
    "file_read",
    FEATURE_HISTORY_PAGING,
    FEATURE_RUN_ACTIONS,
    "attention",
    FEATURE_HANDOFF,
    FEATURE_RADAR,
    FEATURE_MENTIONS,
    FEATURE_SLACK,
    FEATURE_DASHBOARD,
    FEATURE_PROCESSES,
    FEATURE_SLACK_ACTIONS,
    FEATURE_PROCESSES_V2,
    FEATURE_LINKED_SESSIONS,
    FEATURE_MENTION_ACTIONS,
    FEATURE_PR_REVIEWED_ELSEWHERE,
    FEATURE_INBOX_SETTINGS,
    FEATURE_SLACK_PARITY,
    FEATURE_SLACK_FILES,
    FEATURE_ITEMS_V2,
    FEATURE_FOCUS_AI,
    FEATURE_RUN_MENU,
    FEATURE_RADAR_ACTIONS,
    FEATURE_PROCESS_FORCE,
    FEATURE_APP_SETTINGS,
    FEATURE_BUDGET_OVERRIDE,
    FEATURE_RUN_LINKS,
    FEATURE_FILE_UPLOAD,
    FEATURE_TOOL_RESULT,
    FEATURE_PROJECT_ADMIN,
    FEATURE_RUN_FETCH,
    FEATURE_SKILLS_RULES,
    FEATURE_MCP_ADMIN,
    FEATURE_RUN_LIST_WORKERS,
    FEATURE_RUN_METRICS,
    FEATURE_PROMPT_INDEX,
    FEATURE_SETTINGS_DRIVEN_RUNS,
    FEATURE_PRE_START_ENGINE,
    FEATURE_FILE_GIT_STATUS,
    FEATURE_FILE_OPS,
    FEATURE_SETTINGS_MIRROR,
    FEATURE_ENGINES_STATUS,
    FEATURE_CODEX_ACCOUNTS,
    FEATURE_DISCORD_THREADS,
    FEATURE_SLACK_ACCOUNTS,
    FEATURE_MY_PRS,
    FEATURE_RUN_RECOVERY,
    FEATURE_DEVICE_SYNC,
    FEATURE_PREWARM,
    FEATURE_STREAM_DELTAS,
];

/// What this Host advertises when a Controller may ask it to prewarm a
/// finished run's process while the follow-up is typed (`prewarm_run`) and to
/// let go of it (`release_prewarm`); see `commands::runs::prewarm_run`. The
/// Host decides whether to (budget, memory, pool size) and answers either way.
pub const FEATURE_PREWARM: &str = "prewarm";

/// What this Host advertises (under the client's `data` flag, for a Controller that browses
/// every run) when a browser may make it pull from another online Devdy desktop:
/// `device_sync_devices`, `device_sync_analyze`, `device_sync_apply`, `device_sync_discard`
/// (see [`crate::remote::device_sync`]). Only the remembered key, only the web categories;
/// project matching, history / undo and re-logins stay on the desktop.
pub const FEATURE_DEVICE_SYNC: &str = "device_sync";

/// What this Host advertises when the Controller may switch the engine of a
/// not-yet-started run via `set_run_engine` (only while status = 'fetched'
/// and the run has no session_id).
pub const FEATURE_PRE_START_ENGINE: &str = "pre_start_engine";

/// What this Host advertises when every run follows Settings for its account,
/// engine and model: no per-run account / engine switch any more, a run may
/// only pin a model (`set_run_model_pin`), and `RunInfo` / `run_meta` carry
/// `model` + `model_pin`.
pub const FEATURE_SETTINGS_DRIVEN_RUNS: &str = "settings_driven_runs";

/// What this Host advertises when `project_file_list` responses include a
/// `file_git_status` map (`path → M|A|D|R|?`).
pub const FEATURE_FILE_GIT_STATUS: &str = "file_git_status";

/// What this Host advertises when it accepts `fs_create_file`, `fs_create_dir`,
/// `fs_rename` and `fs_delete` commands (confined to the project directory,
/// with audit and rate-limiting).
pub const FEATURE_FILE_OPS: &str = "file_ops";

/// What this Host advertises when it serves `settings_snapshot` (read-only)
/// and the four write actions: `settings_set_default_engine`,
/// `settings_set_engine_model`, `settings_set_default_claude_account`,
/// `settings_set_claude_auto_balance`.
pub const FEATURE_SETTINGS_MIRROR: &str = "settings_mirror";

/// What this Host advertises when it serves `engines.status` (read-only):
/// engine state + disk usage. Install / gc / uninstall remain desktop-only.
pub const FEATURE_ENGINES_STATUS: &str = "engines_status";

/// What this Host advertises when `settings_snapshot` includes `codex_accounts` /
/// `codex_auto_balance` and the two write actions `settings_set_default_codex_account`
/// and `settings_set_codex_auto_balance` are accepted. Login, rename and delete
/// remain desktop-only. The web hides the section when this flag is absent.
pub const FEATURE_CODEX_ACCOUNTS: &str = "codex_accounts";

/// What this Host advertises when the Slack thread actions also take Discord
/// threads (read-only: `slack_thread_reply` fails with `reply_unsupported`),
/// with `provider` on each thread and `discord_token` on the token status. The
/// bot token itself is set on the desktop only.
pub const FEATURE_DISCORD_THREADS: &str = "discord_threads";

/// What this Host advertises when it has its own Slack accounts: it takes
/// `slack_translate_thread` (a thread's untranslated messages, see
/// `untranslated_count` on each thread), lists the accounts read-only in
/// `settings_snapshot.slack_accounts`, and the `app_settings` keys
/// `slackAutoTranslate` / `discordAutoTranslate` exist. Adding, testing and
/// deleting an account stay on the desktop.
pub const FEATURE_SLACK_ACCOUNTS: &str = "slack_accounts";

/// What this Host advertises when it serves the My PRs (open PRs the user
/// authored) via `my_prs_list` / `my_prs_refresh` and the `my_prs` stream
/// payload. Requires the client's `pr` flag; the web hides the tab when absent.
pub const FEATURE_MY_PRS: &str = "my_prs";

// ---- Wire types for engines.status -----------------------------------------

/// One engine's state forwarded to the web — `path` intentionally absent.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineStatusWire {
    pub engine: String,
    pub required_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
    pub state: crate::engines::EngineState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<crate::engines::InstallProgress>,
    /// [`crate::engines::EngineError::code`] when state is `broken` or `error`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl From<crate::engines::EngineStatus> for EngineStatusWire {
    fn from(s: crate::engines::EngineStatus) -> Self {
        EngineStatusWire {
            engine: s.engine.as_str().to_string(),
            required_version: s.required_version,
            installed_version: s.installed_version,
            // `s.path` dropped — paths never leave the Host
            state: s.state,
            progress: s.progress,
            error: s.error,
        }
    }
}

/// Per-engine disk usage for the web settings panel (inUse / old bytes only).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineDiskWire {
    pub engine: String,
    pub in_use_bytes: u64,
    pub old_bytes: u64,
}

/// What this Host advertises (under the client's `data` flag) when it serves
/// the Skills and Rules screens: the library of both kinds, a skill's extra
/// files, import / export and the groups ([`crate::remote::library::ACTIONS`]).
pub const FEATURE_SKILLS_RULES: &str = "skills_rules";

/// What this Host advertises (under the client's `data` flag) when it serves
/// project administration: add / remove projects, and project settings'
/// Overview, GitHub board, groups, conflicts and tool permissions
/// ([`crate::remote::command::PROJECT_ADMIN_ACTIONS`]), plus the project
/// list's `conflicts` count.
pub const FEATURE_PROJECT_ADMIN: &str = "project_admin";

/// What this Host advertises (under the client's `data` flag, for a
/// Controller that browses every run) when it serves the MCP servers screen
/// (`mcp_*`, see [`crate::remote::mcp_admin`]). What the Host executes stays
/// desktop-only; secret values are write-only.
pub const FEATURE_MCP_ADMIN: &str = "mcp_admin";

/// Host feature: `request_history` / `open_run` accept a [`HistoryCursor`] and
/// answer with [`StreamPayload::HistoryPage`]. Without a cursor both keep the
/// old full tail replay, so older Controllers are unaffected.
pub const FEATURE_HISTORY_PAGING: &str = "history_paging";

/// Host feature: `run_prompt_index` answers every user prompt of a run's log
/// ([`StreamPayload::PromptIndex`]), and a [`HistoryCursor`] may carry
/// `from` (a forward page starting at a prompt or a window's end, bounded by
/// `until`) — the desktop's jump into the middle of a session and its "show
/// later". Read-only; the same run scope as `request_history`.
pub const FEATURE_PROMPT_INDEX: &str = "prompt_index";

/// One user prompt of a run log, as the Messages panel lists it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PromptIndexEntry {
    /// Byte offset of the record in the run log (a record boundary: pass it as
    /// a [`HistoryCursor`] `from` to open a window starting at this prompt).
    pub offset: u64,
    /// The prompt's text, whitespace collapsed and cut to
    /// [`PROMPT_INDEX_TEXT_MAX`] characters (empty for an images-only prompt).
    pub text: String,
    /// When the record was written (epoch ms), if it carries a timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<i64>,
    /// How many images went with it.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub images: u32,
}

fn is_zero_u32(n: &u32) -> bool {
    *n == 0
}

/// Characters of a prompt's text the index carries: one past the desktop's
/// 160-character jump-list label, so the Controller cuts it (with its `…`)
/// exactly as `turnLabel` does.
pub const PROMPT_INDEX_TEXT_MAX: usize = 161;

/// Which window of a run log a paged history request wants. `before` pages
/// older, `after` catches up from a cached end; neither means the newest
/// `limit` lines.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct HistoryCursor {
    #[serde(default)]
    pub before: Option<u64>,
    #[serde(default)]
    pub after: Option<u64>,
    #[serde(default)]
    pub limit: Option<u32>,
    /// `log_id` of the page the `after` cursor came from.
    #[serde(default)]
    pub log_id: Option<String>,
    /// A forward page starting at this record boundary: at most `limit` lines
    /// toward the end of the log ([`FEATURE_PROMPT_INDEX`]). Takes precedence
    /// over `before` / `after`.
    #[serde(default)]
    pub from: Option<u64>,
    /// With `from`: stop at this offset (a window the Controller already holds
    /// starts there), so the page ends exactly where that window begins.
    #[serde(default)]
    pub until: Option<u64>,
}

/// Feature flag a Controller advertises to perform run lifecycle actions:
/// rename, pin/unpin, delete, rerun, and mark-unread (`run_rename`,
/// `run_set_pinned`, `run_delete`, `run_rerun`, `run_mark_unread`). Without
/// it those actions are refused.
pub const FEATURE_RUN_ACTIONS: &str = "run_actions";

/// Feature flag a Controller advertises to create a cross-engine handoff run
/// (`handoff_run`). Without it that action is refused.
pub const FEATURE_HANDOFF: &str = "handoff";

/// Feature flag a Controller advertises to read the Delivery Radar snapshots
/// (`radar_list`). Without it that action is refused.
pub const FEATURE_RADAR: &str = "radar";

/// Feature flag a Controller advertises to browse GitHub mentions and start
/// "Check with AI" sessions (`mentions_*`, `mention_*`). Without it those
/// actions are refused.
pub const FEATURE_MENTIONS: &str = "mentions";

/// Feature flag a Controller advertises to browse and reply to Slack threads
/// (`slack_*`). Without it those actions are refused.
pub const FEATURE_SLACK: &str = "slack_threads";

/// One slash command exposed to the Controller's composer palette.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlashCommandInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// One saved prompt exposed to the Controller's composer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedPromptInfo {
    pub id: String,
    pub title: String,
    pub body: String,
}

/// One selectable model within an engine.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelOption {
    pub id: String,
    pub label: String,
}

/// One engine + its selectable models exposed to the Controller.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineOption {
    pub id: String,
    pub label: String,
    pub models: Vec<ModelOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
}

/// An image attachment carried on a Controller turn (base64, no `data:` prefix).
#[derive(Debug, Clone, Deserialize)]
pub struct ImageAttachmentWire {
    /// Original filename (accepted for display/logging; not required downstream).
    #[allow(dead_code)]
    pub name: String,
    pub mime: String,
    pub data_base64: String,
}

/// The link payload the desktop encodes into the QR / copy-link. Carries the
/// high-entropy `link_secret` out-of-band — it is NEVER sent to the relay.
#[derive(Debug, Clone, Serialize)]
pub struct LinkPayload {
    pub relay_url: String,
    pub host_fingerprint: String,
    pub rendezvous_code: String,
    pub run_id: String,
    pub link_secret: String,
}

/// One repo of a project, as the fetch panel matches a pasted link: its
/// provider slug (`owner/repo`, or the GitLab project path) and its name. No
/// path, host or account.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FetchRepo {
    pub id: String,
    pub name: String,
    /// `github` | `gitlab`.
    pub provider: String,
    /// None when the repo has no provider coordinates (it can't be fetched from).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
}

/// One interrupted session ([`StreamPayload::InterruptedRuns`]). No paths: its
/// worktree goes out as the folder name only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InterruptedRunWire {
    pub run_id: String,
    pub project_id: String,
    pub project_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub run_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_number: Option<i64>,
    pub engine: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_name: Option<String>,
    /// RFC3339: when the interruption was noticed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupted_at: Option<String>,
    /// Has a CLI session to resume.
    pub resumable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conductor_run_id: Option<String>,
    /// Its interrupted workers (a conductor).
    #[serde(default)]
    pub worker_ids: Vec<String>,
    /// Uncommitted changes in its working directory (None = unknown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_changed: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_untracked: Option<u32>,
}

/// One run's outcome in [`StreamPayload::InterruptedResumed`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InterruptedResumeWire {
    pub run_id: String,
    /// `resumed` | `not_resumable` | `not_interrupted` | `cap_reached` | `failed`.
    pub outcome: String,
    /// The conductor a worker was resumed (or not) with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conductor_run_id: Option<String>,
    /// A short code for `failed` (`run_active`, `over_budget`, `engine_*`,
    /// `worktree_missing`, `session_missing`, `resume_failed`…), never raw text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// One project the Controller can start a run in.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectInfo {
    pub id: String,
    pub name: String,
    pub path: String,
    /// What the desktop's project card shows in its footer (default accounts,
    /// mapped servers). Only for a Controller that negotiated
    /// [`FEATURE_DATA`] (it already sees these names as project switches);
    /// absent otherwise and from an older Host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links: Option<ProjectLinks>,
    /// Unresolved skill + rule sync conflicts (the desktop sidebar's Projects
    /// badge); sent with `links`, absent when none.
    #[serde(default, skip_serializing_if = "no_conflicts")]
    pub conflicts: u32,
}

fn no_conflicts(n: &u32) -> bool {
    *n == 0
}

/// A project's linked accounts and servers, as labels only — never a login,
/// host, port, region, subscription, profile, key path or token.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProjectLinks {
    /// The default GitHub account and how many the project enables.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github: Option<AccountLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gitlab: Option<AccountLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aws: Option<AccountLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub azure: Option<AccountLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloudflare: Option<AccountLink>,
    /// Mapped VPS servers, by role then label.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub servers: Vec<ServerLink>,
}

/// A project's default account of one kind. Label only: account ids are
/// internal to the Host and must not leave it on this auto-pushed list (the
/// default is marked on the `project_toggles` rows instead).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountLink {
    /// The account's label; `None` when the default points at a deleted account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Accounts of this kind the project enables (the default among them).
    pub count: u32,
}

/// One VPS server mapped to a project under a role.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerLink {
    pub id: String,
    pub label: String,
    pub role: String,
    /// The last connection check: `online` / `offline` / `unknown`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

/// One row in a [`StreamPayload::RunList`] — non-secret run metadata mirroring
/// the desktop run list.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunInfo {
    pub id: String,
    pub project_id: String,
    pub project_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Run kind (`session` / `issue` / `pr` …).
    #[serde(rename = "type")]
    pub run_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_number: Option<i64>,
    pub status: String,
    pub engine: String,
    /// The model the run's last spawn applied (absent: the engine's default,
    /// or never started).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The run's model pin ([`FEATURE_SETTINGS_DRIVEN_RUNS`]); absent = it
    /// follows the Settings model for its engine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_pin: Option<String>,
    pub created_at: String,
    /// Most recent activity timestamp (finished/started/created) for sorting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    /// When the run's last turn ended. A multi-turn session's sidecar exits
    /// after every turn (status `done`, waiting for the next message) while
    /// `updated_at` stays on the last user activity — so the Inbox's "since
    /// last visit" keys on this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    /// Pinned to the top of the desktop History. The list already arrives in
    /// desktop order; this only lets the Controller badge the row.
    #[serde(default)]
    pub pinned: bool,
    /// Position inside the project's pinned group (manual, drag-and-drop
    /// order); 0 when unpinned. Absent from an older Host.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pin_order: i64,
    /// When the user last saw the run's result (any device, or the desktop).
    /// Finished after this = unread. Absent from an older Host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen_at: Option<String>,
    /// Conductor workers this run spawned (0 for a plain run), and how many of
    /// them are still running. Workers are not listed themselves.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub worker_count: i64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub workers_running: i64,
    /// True if the desktop has marked this run as protected (cannot be deleted
    /// through the normal delete flow). Used by the Controller to disable the
    /// delete action for this row.
    #[serde(default)]
    pub protected: bool,
    /// Branch name of the worktree the run is bound to, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_branch: Option<String>,
    /// Running right now, by the desktop Dashboard's rule: its sidecar is in
    /// the run registry, or it is a conductor with a live worker. `status`
    /// alone can say `running` for a row nothing drives any more, or
    /// `fetched` for an issue / PR run that never started. Always sent, so a
    /// Controller can tell an older Host (no field) apart.
    #[serde(default)]
    pub live: bool,
    /// The issue / PR page on GitHub / GitLab for an issue / PR run whose repo
    /// is known ([`FEATURE_RUN_MENU`]); the session menu's "Open on GitHub".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_url: Option<String>,
    /// `conductor` for a conductor session (even before it spawns a worker),
    /// `worker` for a worker; absent for a plain run or from an older Host
    /// ([`FEATURE_RUN_LIST_WORKERS`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// The conductor that spawned this worker (only in `run_list.workers`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conductor_run_id: Option<String>,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// A command from the Controller (SRS §5.2). `action` is validated against the
/// frozen allow-list before anything else runs (FR-009/AC-12).
#[derive(Debug, Clone, Deserialize)]
pub struct CmdPayload {
    /// Always `"cmd"` in the SRS example; not required for dispatch.
    #[serde(default)]
    #[allow(dead_code)]
    pub kind: Option<String>,
    /// The requested action (allow-list gated).
    pub action: String,
    /// Optional Controller-generated correlation id for delivery ack.
    #[serde(default)]
    pub command_id: Option<String>,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub request_id: Option<String>,
    /// `respond_permission`: `allow_once` | `deny_once` | `allow_always` | `deny_always` (BR-016/AC-17).
    #[serde(default)]
    pub decision: Option<String>,
    /// `respond_permission` for `AskUserQuestion`: the selected answers
    /// (`{ question: answer }`). Forwarded verbatim to the sidecar; only ever
    /// paired with an `allow_once` decision (never relaxes the decision gate).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<serde_json::Value>,
    /// `start_run` / `send_chat_message`: free-form message text.
    #[serde(default)]
    pub text: Option<String>,
    /// `start_run`: project to create a session run in (when no run_id given).
    #[serde(default)]
    pub project_id: Option<String>,
    /// `handoff_run`: the target engine (`claude` | `codex`). Ignored by
    /// `start_run`: new runs take the Settings' default engine.
    #[serde(default)]
    pub engine: Option<String>,
    /// `set_run_model_pin`: the model to pin on the run (blank / "default"
    /// unpins). Ignored by every other action (`start_run`, `set_run_meta`…).
    #[serde(default)]
    pub model: Option<String>,
    /// `start_run` / `set_run_meta`: the permission mode to apply. Honored for
    /// execution (desktop parity); a blank/omitted value falls back to the
    /// settings default. Also mirrored to the desktop composer via the meta store.
    #[serde(default)]
    pub permission_mode: Option<String>,
    /// A slash command name the Controller invoked (accepted+ignored in v1).
    #[serde(default)]
    #[allow(dead_code)]
    pub slash_command: Option<String>,
    /// @mentioned file paths, inlined into the prompt text.
    #[serde(default)]
    pub mentions: Option<Vec<String>>,
    /// Image attachments (base64), converted to the internal ImageAttachment.
    #[serde(default)]
    pub attachments: Option<Vec<ImageAttachmentWire>>,
    /// Which credential the Controller believes it authenticated with
    /// (`otp` | `session`) — advisory only.
    #[serde(default)]
    #[allow(dead_code)]
    pub auth_mode: Option<String>,
    /// Optional capability flags the Controller advertises on its FIRST (auth)
    /// frame, e.g. [`FEATURE_OUTPUT_BATCH`]. Absent for older bundles, which is
    /// why every negotiated feature must default to the old behaviour.
    #[serde(default)]
    pub client_features: Option<Vec<String>>,
    // ---- Data features ([`FEATURE_DATA`]) ----
    /// The todo / note / skill / rule / MCP server a data action targets.
    #[serde(default)]
    pub item_id: Option<String>,
    /// `todo_update` / `note_update`: the fields to change. A missing key is
    /// left alone, `null` clears it.
    #[serde(default)]
    pub patch: Option<serde_json::Value>,
    /// `note_search`: the text to look for in titles and contents.
    #[serde(default)]
    pub query: Option<String>,
    /// `note_add`: the note's title.
    #[serde(default)]
    pub title: Option<String>,
    /// `note_add`: the note's Markdown.
    #[serde(default)]
    pub content: Option<String>,
    /// `todo_add`: local `YYYY-MM-DD` deadline.
    #[serde(default)]
    pub due_date: Option<String>,
    /// `todo_add`: local `HH:MM` on `due_date`.
    #[serde(default)]
    pub due_time: Option<String>,
    /// `todo_add`: 1 | 2 | 3 (Focus priority).
    #[serde(default)]
    pub priority: Option<i64>,
    /// `todo_add`: estimate in minutes.
    #[serde(default)]
    pub estimate_min: Option<i64>,
    /// `todo_add`: the todo's source link (http(s) or a shorthand; normalised
    /// by the Host).
    #[serde(default)]
    pub source_url: Option<String>,
    /// `focus_settings_set`: the Focus settings to store (a missing key keeps
    /// its current value).
    #[serde(default)]
    pub settings: Option<serde_json::Value>,
    /// `project_toggle_set`: `skill` | `rule` | `mcp` | `builtin_mcp`.
    #[serde(default)]
    pub toggle_kind: Option<String>,
    /// `project_toggle_set`: the new state.
    #[serde(default)]
    pub enabled: Option<bool>,
    // ---- Web Push ([`FEATURE_PUSH`]) ----
    /// `push_*`: the browser's push endpoint (identifies the subscription).
    #[serde(default)]
    pub endpoint: Option<String>,
    /// `push_subscribe`: the subscription's P-256 public key (base64url).
    #[serde(default)]
    pub p256dh: Option<String>,
    /// `push_subscribe`: the subscription's auth secret (base64url).
    #[serde(default)]
    pub auth: Option<String>,
    /// `push_subscribe`: a device name for the desktop list.
    #[serde(default)]
    pub label: Option<String>,
    /// `push_visibility`: whether the controller is on screen.
    #[serde(default)]
    pub visible: Option<bool>,
    /// `push_subscribe`: the phone re-subscribed on its own (not a tap on
    /// "turn on"), so a removal on the desktop stands.
    #[serde(default)]
    pub auto: Option<bool>,
    /// `list_plan_usage`: the user asked for fresh numbers (the sheet's
    /// Refresh button) — probe even when the snapshot is not stale yet.
    #[serde(default)]
    pub refresh: Option<bool>,
    /// `push_events_set`: the kinds this device wants.
    #[serde(default)]
    pub events: Option<crate::remote::push::coalesce::PushEvents>,
    // ---- Conductor workers ([`FEATURE_CONDUCTOR_WORKERS`]) ----
    /// `conductor_set_max_workers`: the new cap (clamped by the Host).
    #[serde(default)]
    pub max_workers: Option<i64>,
    /// `read_project_file`: the file to open (relative to the run's working
    /// directory, or absolute inside it).
    #[serde(default)]
    pub path: Option<String>,
    /// `run_upload_file`: the attached file's name (reduced to a plain name).
    #[serde(default)]
    pub file_name: Option<String>,
    /// `run_upload_file`: the file's bytes, base64 (bounded by the Host).
    #[serde(default)]
    pub data_base64: Option<String>,
    /// `start_run` / `send_chat_message`: the user saw the over-budget warning
    /// and chose to go on (the desktop's budget confirm). Only `true` lifts
    /// the guardrail for this one turn ([`FEATURE_BUDGET_OVERRIDE`]).
    #[serde(default)]
    pub override_budget: Option<bool>,
    /// `start_run` / `send_chat_message`: a stable id for a message queued
    /// offline, so a re-send after a lost ack is not delivered twice.
    #[serde(default)]
    pub client_msg_id: Option<String>,
    // ---- History paging ([`FEATURE_HISTORY_PAGING`]) ----
    /// `request_history` / `open_run`: page the log instead of the full tail.
    #[serde(default)]
    pub history: Option<HistoryCursor>,
    // ---- Delivery Radar ([`FEATURE_RADAR`]) ----
    /// `radar_list`: project ids to fetch snapshots for (empty = all).
    #[serde(default)]
    pub project_ids: Option<Vec<String>>,
    // ---- Background processes ([`FEATURE_PROCESSES_V2`]) ----
    /// `cleanup_leftovers`: the entry ids the phone shows as leftover / orphan
    /// — only those are stopped.
    #[serde(default)]
    pub item_ids: Option<Vec<String>>,
    // ---- Linked sessions ([`FEATURE_LINKED_SESSIONS`]) ----
    /// `linked_runs_list` / `linked_run_unlink` / `item_start_session`: what
    /// `item_id` names — `slack` | `note` | `todo`.
    #[serde(default)]
    pub link_kind: Option<String>,
    /// `linked_run_link`: `picker` (default) or `captured` (a note / todo
    /// written from inside the session).
    #[serde(default)]
    pub link_source: Option<String>,
    /// `slack_thread_start_session`: create the linked session without
    /// starting it (the desktop's "New session from this thread": the
    /// Controller prefills its composer).
    #[serde(default)]
    pub draft: Option<bool>,
    // ---- GitHub Mentions ([`FEATURE_MENTION_ACTIONS`]) ----
    /// `mention_set_category`: `reply` | `fyi` | `done`, or `auto` to let
    /// Devdy sort the mention again.
    #[serde(default)]
    pub category: Option<String>,
    /// `mention_mute` / `mention_unmute`: `thread` | `repo`.
    #[serde(default)]
    pub scope: Option<String>,
    // ---- Inbox settings ([`FEATURE_INBOX_SETTINGS`]) ----
    /// `pr_prompt_get` / `pr_prompt_set`: `review` | `rereview`.
    #[serde(default)]
    pub prompt_kind: Option<String>,
    /// `pr_prompt_set` / `mention_prompt_set`: use this saved prompt
    /// (Settings → Prompt Templates). Absent / blank: the custom `text`.
    #[serde(default)]
    pub saved_prompt_id: Option<String>,
    /// `pr_inbox_set_poll`: the background check interval (0 = off).
    #[serde(default)]
    pub minutes: Option<u64>,
    /// `mentions_set_lookback`: how many days back to look.
    #[serde(default)]
    pub days: Option<i64>,
    // ---- Slack ([`FEATURE_SLACK_PARITY`]) ----
    /// `slack_customer_mark` / `_unmark`: the Slack user (`item_id` is the
    /// thread, whose workspace it belongs to).
    #[serde(default)]
    pub user_id: Option<String>,
    // ---- Session menu / Dashboard History ([`FEATURE_RUN_MENU`]) ----
    /// `run_history_list`: only runs unread since the user last saw them.
    #[serde(default)]
    pub unread_only: Option<bool>,
    /// `run_history_list`: the last row of the previous page
    /// (`lastActivityAt`, `runId`); absent starts from the newest.
    #[serde(default)]
    pub before_at: Option<String>,
    #[serde(default)]
    pub before_id: Option<String>,
    /// `run_history_list`: rows wanted (the Host caps it).
    #[serde(default)]
    pub limit: Option<u32>,
    /// `runs_mark_unread`: the runs to mark unread (an Undo of mark-all-read);
    /// `interrupted_runs_resume` / `interrupted_runs_dismiss`: the runs to act on.
    #[serde(default)]
    pub run_ids: Option<Vec<String>>,
    // ---- Background processes ([`FEATURE_PROCESS_FORCE`]) ----
    /// `kill_process`: SIGKILL at once instead of SIGTERM → grace → SIGKILL.
    #[serde(default)]
    pub force: Option<bool>,
    // ---- Fetch Issue / PR ([`FEATURE_RUN_FETCH`]) ----
    /// `run_fetch` of a PR / MR: the issue it resolves, typed by the user when
    /// the PR names none (the desktop's linked-issue step).
    #[serde(default)]
    pub linked_issue: Option<u64>,
    // ---- MCP servers ([`FEATURE_MCP_ADMIN`]) ----
    /// `mcp_server_create` / `_update` / `_test`: the server's fields. Secret
    /// values in it are write-only and hidden from `Debug`.
    #[serde(default)]
    pub mcp: Option<crate::remote::mcp_admin::McpCmdWire>,
    // ---- Device sync ([`FEATURE_DEVICE_SYNC`]) ----
    /// `device_sync_*`: what to pull / apply, parsed strictly by
    /// [`crate::remote::device_sync::parse_wire`] (no password field exists).
    #[serde(default)]
    pub sync: Option<serde_json::Value>,
    // ---- File-tree mutations ([`FEATURE_FILE_OPS`]) ----
    /// `fs_rename`: the existing relative path to rename/move.
    #[serde(default)]
    pub from: Option<String>,
    /// `fs_rename`: the new relative path (parent must exist).
    #[serde(default)]
    pub to: Option<String>,
}

/// The E2E handshake exchange (spec §3). Ephemeral public keys are NOT secret,
/// so this rides in the `cipher` field as base64(JSON) over a `control` data
/// frame — the relay still cannot forge a session key without the out-of-band
/// `psk`. `host_fingerprint` lets the Controller detect a relay MITM (SEC-006).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HandshakePayload {
    /// Host → Controller: offer the Host's ephemeral public key + fingerprint.
    HsOffer {
        host_pub: String,         // hex
        host_fingerprint: String, // hex
    },
    /// Controller → Host: answer with the Controller's ephemeral public key.
    HsAnswer {
        controller_pub: String, // hex
    },
    /// Host → Controller: the first sealed frame opened with none of the
    /// accepted secrets (wrong OTP, or a session token that was rotated away by
    /// the kill switch / a password change). Unsealed by necessity — the Host
    /// has no key the Controller shares — and carries nothing.
    HsReject,
    /// Host → device-sync puller: the pull was refused before any key was
    /// shared (`wrong_password`, `rate_limited`, `bad_request`). Unsealed for
    /// the same reason as [`HandshakePayload::HsReject`]; carries only the code.
    SyncReject { reason: String },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::push::coalesce::PushEvents;

    #[test]
    fn session_token_advertises_host_features() {
        let v = serde_json::to_value(StreamPayload::SessionToken {
            token: "t".into(),
            run_id: "r".into(),
            rendezvous_code: "c".into(),
            idle_expires_at: 1,
            host_features: HOST_FEATURES.iter().map(|f| f.to_string()).collect(),
            host_locale: Some("vi".into()),
            host_version: Some("1.2.3".into()),
        })
        .unwrap();
        assert_eq!(v["host_locale"], "vi");
        assert_eq!(v["host_version"], "1.2.3");
        assert_eq!(
            v["host_features"],
            serde_json::json!([
                "data",
                "inbox",
                "remember",
                "push",
                "focus",
                "pr",
                "seen",
                "conductor_workers",
                "file_read",
                "history_paging",
                "run_actions",
                "attention",
                "handoff",
                "radar",
                "mentions",
                "slack_threads",
                "dashboard",
                "processes",
                "slack_actions",
                "processes_v2",
                "linked_sessions",
                "mention_actions",
                "pr_reviewed_elsewhere",
                "inbox_settings",
                "slack_parity",
                "slack_files",
                "items_v2",
                "focus_ai",
                "run_menu",
                "radar_actions",
                "process_force",
                "app_settings",
                "budget_override",
                "run_links",
                "file_upload",
                "tool_result",
                "project_admin",
                "run_fetch",
                "skills_rules",
                "mcp_admin",
                "run_list_workers",
                "run_metrics",
                "prompt_index",
                "settings_driven_runs",
                "pre_start_engine",
                "file_git_status",
                "file_ops",
                "settings_mirror",
                "engines_status",
                "codex_accounts",
                "discord_threads",
                "slack_accounts",
                "my_prs",
                "run_recovery",
                "device_sync",
                "prewarm",
                "stream_deltas"
            ])
        );
    }

    #[test]
    fn host_features_has_no_duplicates_and_includes_engines_status() {
        let set: std::collections::HashSet<&str> = HOST_FEATURES.iter().copied().collect();
        assert_eq!(
            set.len(),
            HOST_FEATURES.len(),
            "HOST_FEATURES has duplicates"
        );
        assert!(
            set.contains(FEATURE_ENGINES_STATUS),
            "engines_status must be advertised"
        );
    }

    #[test]
    fn engines_status_wire_drops_path() {
        use crate::engines::{Engine, EngineState, EngineStatus};
        let full = EngineStatus {
            engine: Engine::Claude,
            required_version: "2.0.0".into(),
            installed_version: Some("2.0.0".into()),
            path: Some(std::path::PathBuf::from(
                "/Users/x/.devdy/engines/claude/2.0.0/claude",
            )),
            state: EngineState::Ok,
            progress: None,
            error: None,
        };
        let wire = EngineStatusWire::from(full);
        let v = serde_json::to_value(&wire).unwrap();
        assert!(
            v.get("path").is_none(),
            "path must not be forwarded to the web"
        );
        assert_eq!(v["engine"], "claude");
        assert_eq!(v["state"], "ok");
    }

    #[test]
    fn run_menu_frames_match_the_controller() {
        let row = crate::runs::run_history::HistoryRun {
            run_id: "r1".into(),
            project_id: "p1".into(),
            project_name: "Proj".into(),
            run_type: "review_pr".into(),
            ref_number: Some(4),
            title: None,
            ref_title: Some("Fix".into()),
            status: "done".into(),
            engine: "claude".into(),
            role: None,
            worker_count: 0,
            pinned: false,
            protected: true,
            unread: true,
            account_name: Some("Work".into()),
            repo_provider: Some("github".into()),
            repo_path: Some("o/r".into()),
            last_activity_at: "2026-01-01T00:00:00Z".into(),
        };
        let v = serde_json::to_value(StreamPayload::RunHistoryPage {
            command_id: Some("c1".into()),
            rows: vec![row],
        })
        .unwrap();
        assert_eq!(v["kind"], "run_history_page");
        assert_eq!(v["command_id"], "c1");
        // The desktop's camelCase row, as the shared History view reads it.
        assert_eq!(v["rows"][0]["runId"], "r1");
        assert_eq!(v["rows"][0]["lastActivityAt"], "2026-01-01T00:00:00Z");
        assert_eq!(v["rows"][0]["repoPath"], "o/r");

        let v = serde_json::to_value(StreamPayload::RunsMarkedSeen {
            command_id: None,
            run_ids: vec!["a".into()],
        })
        .unwrap();
        assert_eq!(
            v,
            serde_json::json!({ "kind": "runs_marked_seen", "run_ids": ["a"] })
        );

        let v = serde_json::to_value(StreamPayload::RunLog {
            command_id: Some("c2".into()),
            run_id: "r1".into(),
            path: Some("~/p/.devdy/runs/r1.log".into()),
            text: "x\n".into(),
            size: 9,
            truncated: false,
        })
        .unwrap();
        assert_eq!(v["kind"], "run_log");
        assert_eq!(v["path"], "~/p/.devdy/runs/r1.log");
        assert!(v.get("truncated").is_none(), "false is left out");

        let ack = serde_json::to_value(StreamPayload::CommandAck {
            command_id: "c3".into(),
            action: "runs_clear_all".into(),
            accepted: true,
            reason: None,
            run_id: None,
            item_id: None,
            count: Some(3),
        })
        .unwrap();
        assert_eq!(ack["count"], 3);
    }

    #[test]
    fn run_menu_command_fields_parse() {
        let cmd: CmdPayload = serde_json::from_value(serde_json::json!({
            "action": "run_history_list",
            "query": "fix",
            "unread_only": true,
            "before_at": "2026-01-01",
            "before_id": "r9",
            "limit": 40,
        }))
        .unwrap();
        assert_eq!(cmd.unread_only, Some(true));
        assert_eq!(cmd.before_at.as_deref(), Some("2026-01-01"));
        assert_eq!(cmd.before_id.as_deref(), Some("r9"));
        assert_eq!(cmd.limit, Some(40));
        let cmd: CmdPayload = serde_json::from_value(
            serde_json::json!({ "action": "runs_mark_unread", "run_ids": ["a", "b"] }),
        )
        .unwrap();
        assert_eq!(
            cmd.run_ids.as_deref(),
            Some(&["a".to_string(), "b".to_string()][..])
        );
    }

    #[test]
    fn push_config_wire_matches_the_controller() {
        let v = serde_json::to_value(StreamPayload::PushConfig {
            vapid_public_key: "BPk".into(),
            subscribed: true,
            events: Default::default(),
            device_events: Some(PushEvents {
                done: false,
                ..Default::default()
            }),
        })
        .unwrap();
        assert_eq!(
            v,
            serde_json::json!({
                "kind": "push_config", "vapid_public_key": "BPk", "subscribed": true,
                "events": { "pending": true, "done": true, "failed": true, "focus": true, "quota": true },
                "device_events": { "pending": true, "done": false, "failed": true, "focus": true, "quota": true }
            })
        );
    }

    #[test]
    fn plan_usage_wire_is_additive() {
        // An older Host's frame (no windows, not refreshing) still serializes
        // exactly as before.
        let old = serde_json::to_value(StreamPayload::PlanUsage {
            claude: None,
            codex: None,
            claude_account: None,
            claude_accounts: vec![ClaudeAccountUsage {
                id: "a".into(),
                label: "work".into(),
                active: true,
                budget: None,
                windows: None,
            }],
            codex_accounts: vec![],
            claude_windows: None,
            codex_windows: None,
            refreshing: false,
        })
        .unwrap();
        assert_eq!(
            old,
            serde_json::json!({
                "kind": "plan_usage",
                "claude_accounts": [{ "id": "a", "label": "work", "active": true }]
            })
        );
        let new = serde_json::to_value(StreamPayload::PlanUsage {
            claude: None,
            codex: None,
            claude_account: None,
            claude_accounts: vec![],
            codex_accounts: vec![],
            claude_windows: None,
            codex_windows: Some(serde_json::json!({ "five_hour": { "percent": 12 } })),
            refreshing: true,
        })
        .unwrap();
        assert_eq!(new["refreshing"], true);
        assert_eq!(new["codex_windows"]["five_hour"]["percent"], 12);
        let cmd: CmdPayload = serde_json::from_value(
            serde_json::json!({ "kind": "cmd", "action": "list_plan_usage", "refresh": true }),
        )
        .unwrap();
        assert_eq!(cmd.refresh, Some(true));
    }

    #[test]
    fn cmd_payload_parses_push_events_set() {
        let cmd: CmdPayload = serde_json::from_value(serde_json::json!({
            "kind": "cmd", "action": "push_events_set", "endpoint": "https://fcm.googleapis.com/x",
            "events": { "pending": true, "done": false, "failed": true }
        }))
        .unwrap();
        // A Controller that predates Focus reminders (or quota alerts) leaves them on.
        assert_eq!(
            cmd.events,
            Some(PushEvents {
                done: false,
                ..Default::default()
            })
        );
    }

    #[test]
    fn cmd_payload_parses_push_subscribe() {
        let cmd: CmdPayload = serde_json::from_value(serde_json::json!({
            "kind": "cmd", "action": "push_subscribe", "endpoint": "https://fcm.googleapis.com/x",
            "p256dh": "BCV", "auth": "BTB", "label": "iPhone"
        }))
        .unwrap();
        assert_eq!(
            cmd.endpoint.as_deref(),
            Some("https://fcm.googleapis.com/x")
        );
        assert_eq!(
            (cmd.p256dh.as_deref(), cmd.auth.as_deref()),
            (Some("BCV"), Some("BTB"))
        );
        assert_eq!(cmd.label.as_deref(), Some("iPhone"));
    }

    #[test]
    fn broker_prompts_are_marked_once_only_on_the_wire() {
        let req = |once_only| StreamPayload::PermissionRequest {
            run_id: "r".into(),
            request_id: "q".into(),
            tool: "gh".into(),
            input: serde_json::Value::Null,
            cwd: None,
            once_only,
            conductor_run_id: None,
        };
        assert_eq!(serde_json::to_value(req(true)).unwrap()["once_only"], true);
        assert!(serde_json::to_value(req(false))
            .unwrap()
            .get("once_only")
            .is_none());
    }

    #[test]
    fn worker_prompts_name_their_conductor_on_the_wire() {
        let v = serde_json::to_value(StreamPayload::PermissionRequest {
            run_id: "w".into(),
            request_id: "q".into(),
            tool: "Bash".into(),
            input: serde_json::Value::Null,
            cwd: None,
            once_only: false,
            conductor_run_id: Some("c".into()),
        })
        .unwrap();
        assert_eq!(v["conductor_run_id"], "c");
    }

    #[test]
    fn conductor_workers_wire_matches_the_controller() {
        let v = serde_json::to_value(StreamPayload::ConductorWorkers {
            conductor_run_id: "c".into(),
            max_workers: Some(3),
            workers: vec![ConductorWorkerInfo {
                id: "w".into(),
                role_label: Some("reviewer".into()),
                title: Some("Check the diff".into()),
                status: "running".into(),
                run_status: "running".into(),
                awaiting_permission: true,
                engine: "claude".into(),
                model: None,
                last_activity_at: None,
                project_id: "p".into(),
            }],
        })
        .unwrap();
        assert_eq!(
            v,
            serde_json::json!({
                "kind": "conductor_workers", "conductor_run_id": "c", "max_workers": 3,
                "workers": [{
                    "id": "w", "role_label": "reviewer", "title": "Check the diff",
                    "status": "running", "run_status": "running", "awaiting_permission": true,
                    "engine": "claude", "project_id": "p"
                }]
            })
        );
    }

    #[test]
    fn cmd_payload_parses_max_workers() {
        let cmd: CmdPayload = serde_json::from_value(serde_json::json!({
            "kind": "cmd", "action": "conductor_set_max_workers", "run_id": "c", "max_workers": 4
        }))
        .unwrap();
        assert_eq!(cmd.max_workers, Some(4));
    }

    #[test]
    fn envelope_wire_matches_relay_field_names() {
        let e = Envelope::register_host("dev-1", "tok");
        let j = serde_json::to_value(&e).unwrap();
        assert_eq!(j["t"], "register_host");
        assert_eq!(j["device_id"], "dev-1");
        assert_eq!(j["auth_token"], "tok");
        // Empty room_id + None options are omitted or empty, never null noise.
        assert_eq!(j["room_id"], "");
        assert!(j.get("cipher").is_none());
    }

    #[test]
    fn hs_reject_wire_matches_the_controller() {
        // `src/controller/protocol.ts` `isHsReject` reads exactly this.
        let j = serde_json::to_value(HandshakePayload::HsReject).unwrap();
        assert_eq!(j, serde_json::json!({ "kind": "hs_reject" }));
    }

    #[test]
    fn data_frame_roundtrips() {
        let e = Envelope::data(FrameType::Stream, "rm_1", "Y2lwaGVy".to_string(), 7);
        let text = serde_json::to_string(&e).unwrap();
        let back: Envelope = serde_json::from_str(&text).unwrap();
        assert_eq!(back.t, FrameType::Stream);
        assert_eq!(back.room_id, "rm_1");
        assert_eq!(back.cipher.as_deref(), Some("Y2lwaGVy"));
        assert_eq!(back.seq, Some(7));
    }

    #[test]
    fn cmd_payload_parses_respond_permission() {
        let v = serde_json::json!({
            "kind": "cmd", "action": "respond_permission",
            "run_id": "r_1", "request_id": "p_9", "decision": "allow_once"
        });
        let cmd: CmdPayload = serde_json::from_value(v).unwrap();
        assert_eq!(cmd.action, "respond_permission");
        assert_eq!(cmd.request_id.as_deref(), Some("p_9"));
        assert_eq!(cmd.decision.as_deref(), Some("allow_once"));
        // No AskUserQuestion answers on a plain permission response.
        assert!(cmd.answers.is_none());
    }

    #[test]
    fn cmd_payload_parses_ask_user_question_answers() {
        let v = serde_json::json!({
            "kind": "cmd", "action": "respond_permission",
            "run_id": "r_1", "request_id": "p_9", "decision": "allow_once",
            "answers": { "Which framework?": "Vue, React" }
        });
        let cmd: CmdPayload = serde_json::from_value(v).unwrap();
        assert_eq!(cmd.decision.as_deref(), Some("allow_once"));
        let answers = cmd.answers.expect("answers present");
        assert_eq!(answers["Which framework?"], "Vue, React");
    }
}
