//! Pure command-validation logic for the Remote Control host agent.
//!
//! These functions hold ZERO I/O so they are directly unit-testable and cover
//! the security-critical AC:
//! - AC-12 (FR-009): allow-list — only listed actions accepted; others rejected.
//! - AC-17 (BR-016/SEC-011 v1.2): a remote `respond_permission` must name its
//!   scope explicitly: `allow_once`/`deny_once`, or `allow_always`/`deny_always`
//!   (the desktop's per-project "remember" path). Anything else is rejected.
//! - A remote `start_run` / `set_run_meta` may set any permission mode the
//!   desktop can (parity by explicit product decision; the trust boundary is
//!   device approval, not a locked-down remote mode).
//! - AC-10 (BR-009): idempotency — a `request_id` is answered at most once.
//! - AC-18 (BR-017): rate-limit 30 commands/minute per Controller.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

/// CMD_RATE_LIMIT — max commands a Controller may send per minute (BR-017).
pub const CMD_RATE_LIMIT: u32 = 30;
/// The rate-limit window.
pub const CMD_RATE_WINDOW: Duration = Duration::from_secs(60);

/// The actions a Controller is allowed to invoke (FR-009). `list_runs` is a
/// read-only browse of run metadata (added for full desktop parity — the trust
/// boundary is device approval, not per-run share).
pub const ALLOW_LIST: [&str; 182] = [
    "respond_permission",
    "start_run",
    "request_history",
    "cancel_run",
    "send_chat_message",
    // Start a finished run's process while its follow-up is typed, and let
    // go of it again (host feature `prewarm`, `commands::runs::prewarm_run`).
    // Commands, not reads: they spawn / stop processes, so the 30/min cap holds.
    "prewarm_run",
    "release_prewarm",
    "set_run_meta",
    // Pin / unpin a run's model (host feature `settings_driven_runs`).
    "set_run_model_pin",
    // Switch engine on a not-yet-started run (host feature `pre_start_engine`).
    "set_run_engine",
    "list_runs",
    "list_projects",
    "list_slash_commands",
    "list_engine_models",
    "list_project_files",
    "list_plan_usage",
    "list_saved_prompts",
    // Navigation between runs; refused unless the client advertised multi_run.
    "open_run",
    "close_run",
    // Re-send every still-open permission prompt (the phone's Inbox after a
    // screen lock, when the live frames went nowhere).
    "list_pending",
    // The user saw a run's result (its unread dot clears on every device).
    "run_seen",
    // Todos, notes and project switches; refused unless the client advertised
    // `data` (see DATA_ACTIONS).
    "todo_list",
    "todo_add",
    "todo_update",
    "todo_toggle",
    "todo_delete",
    "note_list",
    "note_search",
    "note_add",
    "note_update",
    "note_delete",
    "project_toggles_get",
    "project_toggle_set",
    "note_get",
    // Focus settings (working hours & reminders) and the todo AI (host
    // feature `focus_ai`); refused unless the client advertised both `data`
    // and `focus` (see FOCUS_ACTIONS).
    "focus_settings_get",
    "focus_settings_set",
    "todo_start_ai",
    "focus_ai_suggest",
    "focus_ai_cancel",
    // Web Push; refused unless the client advertised `push` (see PUSH_ACTIONS).
    "push_config",
    "push_visibility",
    "push_subscribe",
    "push_unsubscribe",
    "push_test",
    "push_events_set",
    // PR inbox; refused unless the client advertised `pr` (see PR_ACTIONS).
    "pr_inbox_list",
    "pr_inbox_refresh",
    "pr_review_start",
    "pr_review_again",
    // The PR inbox's settings (host feature `inbox_settings`, still under the
    // client's `pr` flag): background check interval, review prompts.
    "pr_inbox_set_poll",
    "pr_prompt_get",
    "pr_prompt_set",
    // My PRs (open PRs the user authored); refused unless the client
    // advertised `pr` (same gate as the inbox, see PR_ACTIONS).
    "my_prs_list",
    "my_prs_refresh",
    // A conductor's workers (host feature `conductor_workers`, see
    // CONDUCTOR_ACTIONS).
    "conductor_workers_list",
    "conductor_worker_cancel",
    "conductor_set_max_workers",
    // Read-only file viewer, confined to the run's working directory.
    "read_project_file",
    // A file attached in the composer, written under the project's
    // `.devdy/uploads/` (host feature `file_upload`; multi-run only).
    "run_upload_file",
    // The full output of one tool call, read back from the run log (host
    // feature `tool_result`).
    "run_tool_result",
    // Every user prompt of a run, for the Messages panel (host feature
    // `prompt_index`).
    "run_prompt_index",
    // Run lifecycle actions (rename, pin, delete, rerun, mark-unread); refused
    // unless the client advertised `run_actions` (see RUN_ACTIONS).
    "run_rename",
    "run_set_pinned",
    "run_delete",
    "run_rerun",
    "run_mark_unread",
    // Cross-engine handoff; refused unless the client advertised `handoff`.
    "handoff_run",
    // Delivery Radar snapshot list; refused unless the client advertised `radar`.
    "radar_list",
    // Fetch the boards from GitHub / save the radar settings (host feature
    // `radar_actions`, still under the client's `radar` flag).
    "radar_refresh",
    "radar_settings_set",
    // GitHub mentions; refused unless the client advertised `mentions` (see MENTION_ACTIONS).
    "mentions_list",
    "mentions_refresh",
    "mention_check_start",
    "mention_dismiss",
    // The desktop card menu's other mention actions (host feature
    // `mention_actions`, still under the client's `mentions` flag).
    "mention_mark_read",
    "mention_set_category",
    "mention_mute",
    "mention_unmute",
    "mention_mutes_list",
    // The mentions' settings (host feature `inbox_settings`, still under the
    // client's `mentions` flag): lookback, AI sorting, the check prompt.
    "mentions_set_lookback",
    "mentions_set_ai_triage",
    "mention_prompt_get",
    "mention_prompt_set",
    // Slack threads; refused unless the client advertised `slack_threads` (see SLACK_ACTIONS).
    "slack_threads_list",
    "slack_thread_get",
    "slack_thread_reply",
    "slack_thread_refresh",
    "slack_thread_start_session",
    "slack_thread_rename",
    "slack_thread_set_project",
    "slack_thread_retranslate",
    "slack_thread_add",
    // The Slack window's remaining actions (host feature `slack_parity` /
    // `slack_files`, still under the client's `slack_threads` flag).
    "slack_thread_delete",
    "slack_reply_translate",
    "slack_customers_list",
    "slack_customer_mark",
    "slack_customer_unmark",
    "slack_token_status",
    "slack_file_get",
    // Host feature `slack_accounts`.
    "slack_translate_thread",
    // Background processes; refused unless the client advertised `processes`
    // (see PROCESS_ACTIONS).
    "list_processes",
    "kill_process",
    // kill one specific pid (SEC-013: ownership verified before signalling).
    "kill_pid",
    // stop all leftover / orphan (non-infra) entries at once.
    "cleanup_leftovers",
    // Sessions linked to a Slack thread / note / todo (host feature
    // `linked_sessions`, see LINK_ACTIONS).
    "linked_runs_list",
    "linked_run_unlink",
    "item_start_session",
    // The session menu and Dashboard History (host feature `run_menu`, see
    // RUN_MENU_ACTIONS).
    "run_set_protected",
    "run_refetch",
    "run_log_read",
    "run_history_list",
    "runs_mark_all_seen",
    "runs_mark_unread",
    "runs_clear_all",
    // "Fetch Issue / PR" of the session rail's split button (host feature
    // `run_fetch`, see RUN_FETCH_ACTIONS).
    "run_fetch_repos",
    "run_fetch",
    // Desktop settings a browser may edit, the saved prompt library and the
    // paired devices (host feature `app_settings`, see remote::app_settings).
    "app_settings_get",
    "app_settings_set",
    "saved_prompt_add",
    "saved_prompt_update",
    "saved_prompt_delete",
    "saved_prompts_reorder",
    "devices_list",
    // Link a picked Slack thread / note / todo to a session (the composer's
    // picker), and what a session is linked to (its header menus); host
    // feature `run_links`.
    "linked_run_link",
    "run_links_list",
    // Project administration (host feature `project_admin`); refused unless
    // the client advertised `data` (see PROJECT_ADMIN_ACTIONS).
    "project_detect",
    "project_add",
    "project_remove",
    "project_settings_get",
    "project_rename",
    "project_repo_add",
    "project_repo_remove",
    "project_worktree_remove",
    "project_board_set",
    "project_group_set",
    "project_conflict_resolve",
    "project_tool_perm_set",
    // The Skills & Rules library (host feature `skills_rules`, see
    // remote::library); refused unless the client advertised `data`.
    "library_list",
    "library_get",
    "library_create",
    "library_update",
    "library_delete",
    "library_apply_all",
    "library_reapply",
    "library_import",
    "library_export",
    "skill_file_read",
    "skill_file_write",
    "skill_file_delete",
    "library_group_create",
    "library_group_update",
    "library_group_delete",
    "library_group_reorder",
    "library_group_members_get",
    "library_group_members_set",
    "library_group_apply_all",
    // The MCP servers screen (host feature `mcp_admin`); refused unless the
    // client advertised `data` and browses every run (see remote::mcp_admin).
    "mcp_list",
    "mcp_server_create",
    "mcp_server_update",
    "mcp_server_delete",
    "mcp_server_set_enabled",
    "mcp_builtin_set_enabled",
    "mcp_server_test",
    // File-tree mutations (host feature `file_ops`, see FILE_OPS_ACTIONS);
    // confined to the project directory, with audit and rate-limiting.
    "fs_create_file",
    "fs_create_dir",
    "fs_rename",
    "fs_delete",
    // Settings mirror (host feature `settings_mirror`): account lists + run
    // defaults read-only, plus four targeted write actions.
    "settings_snapshot",
    "settings_set_default_engine",
    "settings_set_engine_model",
    "settings_set_default_claude_account",
    "settings_set_claude_auto_balance",
    "settings_set_default_codex_account",
    "settings_set_codex_auto_balance",
    // Engine status (host feature `engines_status`): state + disk usage, path stripped.
    // Install / gc / uninstall are desktop_only.
    "engines.status",
    // Power-loss recovery (see RECOVERY_ACTIONS).
    "interrupted_runs_list",
    "interrupted_runs_resume",
    "interrupted_runs_dismiss",
    // Pull from another online Devdy desktop (host feature `device_sync`, see
    // remote::device_sync); refused unless the client advertised `data` and
    // browses every run. All on the command budget (a listing dials the relay).
    "device_sync_devices",
    "device_sync_analyze",
    "device_sync_apply",
    "device_sync_discard",
];

/// The file-tree mutation actions (host feature
/// [`crate::remote::protocol::FEATURE_FILE_OPS`]). They need the client's
/// `data` flag and `multi_run` (project-scoped, not pinned to one run).
pub const FILE_OPS_ACTIONS: [&str; 4] =
    ["fs_create_file", "fs_create_dir", "fs_rename", "fs_delete"];

/// Whether `action` is one of the [`FILE_OPS_ACTIONS`].
pub fn is_file_ops_action(action: &str) -> bool {
    FILE_OPS_ACTIONS.contains(&action)
}

/// The project administration actions (host feature
/// [`crate::remote::protocol::FEATURE_PROJECT_ADMIN`]): add / remove a project
/// and the desktop project settings beyond the switches. Like the switches
/// they need the client's `data` flag.
pub const PROJECT_ADMIN_ACTIONS: [&str; 12] = [
    "project_detect",
    "project_add",
    "project_remove",
    "project_settings_get",
    "project_rename",
    "project_repo_add",
    "project_repo_remove",
    "project_worktree_remove",
    "project_board_set",
    "project_group_set",
    "project_conflict_resolve",
    "project_tool_perm_set",
];

/// Whether `action` is one of the [`PROJECT_ADMIN_ACTIONS`].
pub fn is_project_admin_action(action: &str) -> bool {
    PROJECT_ADMIN_ACTIONS.contains(&action)
}

/// Whether a session may run `action` given its negotiated `data` flag and
/// whether it browses every run (`multi_run`): project administration reaches
/// every project, never for a link pinned to one run.
pub fn project_admin_action_permitted(action: &str, data_enabled: bool, multi_run: bool) -> bool {
    (data_enabled && multi_run) || !is_project_admin_action(action)
}

/// The conductor-worker actions: list a conductor's workers, stop one, change
/// its worker cap. Advertised by the Host, so no client flag gates them.
pub const CONDUCTOR_ACTIONS: [&str; 3] = [
    "conductor_workers_list",
    "conductor_worker_cancel",
    "conductor_set_max_workers",
];

/// Whether `action` is one of the [`CONDUCTOR_ACTIONS`].
pub fn is_conductor_action(action: &str) -> bool {
    CONDUCTOR_ACTIONS.contains(&action)
}

/// The data actions: allow-listed, but only for a Controller that advertised
/// [`crate::remote::protocol::FEATURE_DATA`].
pub const DATA_ACTIONS: [&str; 13] = [
    "todo_list",
    "todo_add",
    "todo_update",
    "todo_toggle",
    "todo_delete",
    "note_list",
    "note_search",
    "note_add",
    "note_update",
    "note_delete",
    "project_toggles_get",
    "project_toggle_set",
    "note_get",
];

/// Whether `action` is one of the [`DATA_ACTIONS`].
pub fn is_data_action(action: &str) -> bool {
    DATA_ACTIONS.contains(&action)
}

/// Whether a session may run `action` given its negotiated `data` flag. Every
/// non-data action is unaffected by the flag.
pub fn data_action_permitted(action: &str, data_enabled: bool) -> bool {
    data_enabled || !is_data_action(action)
}

/// The Focus actions: allow-listed, but only for a Controller that advertised
/// both [`crate::remote::protocol::FEATURE_DATA`] and
/// [`crate::remote::protocol::FEATURE_FOCUS`].
pub const FOCUS_ACTIONS: [&str; 5] = [
    "focus_settings_get",
    "focus_settings_set",
    "todo_start_ai",
    "focus_ai_suggest",
    "focus_ai_cancel",
];

/// Whether `action` is one of the [`FOCUS_ACTIONS`].
pub fn is_focus_action(action: &str) -> bool {
    FOCUS_ACTIONS.contains(&action)
}

/// Whether a session may run `action` given whether it negotiated both
/// `data` and `focus`.
pub fn focus_action_permitted(action: &str, focus_enabled: bool) -> bool {
    focus_enabled || !is_focus_action(action)
}

/// The Web Push actions: allow-listed, but only for a Controller that
/// advertised [`crate::remote::protocol::FEATURE_PUSH`].
pub const PUSH_ACTIONS: [&str; 6] = [
    "push_config",
    "push_visibility",
    "push_subscribe",
    "push_unsubscribe",
    "push_test",
    // This device's own kinds; the desktop's switches stay desktop-only.
    "push_events_set",
];

/// Whether `action` is one of the [`PUSH_ACTIONS`].
pub fn is_push_action(action: &str) -> bool {
    PUSH_ACTIONS.contains(&action)
}

/// Whether a session may run `action` given its negotiated `push` flag.
pub fn push_action_permitted(action: &str, push_enabled: bool) -> bool {
    push_enabled || !is_push_action(action)
}

/// The PR inbox actions: allow-listed, but only for a Controller that
/// advertised [`crate::remote::protocol::FEATURE_PR`].
pub const PR_ACTIONS: [&str; 9] = [
    "pr_inbox_list",
    "pr_inbox_refresh",
    "pr_review_start",
    "pr_review_again",
    "pr_inbox_set_poll",
    "pr_prompt_get",
    "pr_prompt_set",
    "my_prs_list",
    "my_prs_refresh",
];

/// Whether `action` is one of the [`PR_ACTIONS`].
pub fn is_pr_action(action: &str) -> bool {
    PR_ACTIONS.contains(&action)
}

/// Whether a session may run `action` given its negotiated `pr` flag.
pub fn pr_action_permitted(action: &str, pr_enabled: bool) -> bool {
    pr_enabled || !is_pr_action(action)
}

/// Run lifecycle actions: allow-listed, but only for a Controller that
/// advertised [`crate::remote::protocol::FEATURE_RUN_ACTIONS`].
pub const RUN_ACTIONS: [&str; 5] = [
    "run_rename",
    "run_set_pinned",
    "run_delete",
    "run_rerun",
    "run_mark_unread",
];

/// Whether `action` is one of the [`RUN_ACTIONS`].
pub fn is_run_action(action: &str) -> bool {
    RUN_ACTIONS.contains(&action)
}

/// Whether a session may run `action` given its negotiated `run_actions` flag.
pub fn run_action_permitted(action: &str, run_actions_enabled: bool) -> bool {
    run_actions_enabled || !is_run_action(action)
}

/// The session menu / Dashboard History actions (host feature
/// [`crate::remote::protocol::FEATURE_RUN_MENU`]): allow-listed, but only for a
/// Controller that advertised `run_actions` (and, checked in the handler,
/// `multi_run`).
pub const RUN_MENU_ACTIONS: [&str; 7] = [
    "run_set_protected",
    "run_refetch",
    "run_log_read",
    "run_history_list",
    "runs_mark_all_seen",
    "runs_mark_unread",
    "runs_clear_all",
];

/// Whether `action` is one of the [`RUN_MENU_ACTIONS`].
pub fn is_run_menu_action(action: &str) -> bool {
    RUN_MENU_ACTIONS.contains(&action)
}

/// Whether a session may run `action` given its negotiated `run_actions` flag.
pub fn run_menu_action_permitted(action: &str, run_actions_enabled: bool) -> bool {
    run_actions_enabled || !is_run_menu_action(action)
}

/// "Fetch Issue / PR" (host feature
/// [`crate::remote::protocol::FEATURE_RUN_FETCH`]): allow-listed, but only for
/// a Controller that advertised `run_actions` (and, checked in the handler,
/// `multi_run`), like the session menu.
pub const RUN_FETCH_ACTIONS: [&str; 2] = ["run_fetch_repos", "run_fetch"];

/// Whether `action` is one of the [`RUN_FETCH_ACTIONS`].
pub fn is_run_fetch_action(action: &str) -> bool {
    RUN_FETCH_ACTIONS.contains(&action)
}

/// Whether a session may run `action` given its negotiated `run_actions` flag.
pub fn run_fetch_action_permitted(action: &str, run_actions_enabled: bool) -> bool {
    run_actions_enabled || !is_run_fetch_action(action)
}

/// Power-loss recovery (host feature
/// [`crate::remote::protocol::FEATURE_RUN_RECOVERY`]): allow-listed, but only
/// for a Controller that advertised `run_actions` (and, checked in the
/// handler, `multi_run`), like the session menu.
pub const RECOVERY_ACTIONS: [&str; 3] = [
    "interrupted_runs_list",
    "interrupted_runs_resume",
    "interrupted_runs_dismiss",
];

/// Whether `action` is one of the [`RECOVERY_ACTIONS`].
pub fn is_recovery_action(action: &str) -> bool {
    RECOVERY_ACTIONS.contains(&action)
}

/// Whether a session may run `action` given its negotiated `run_actions` flag.
pub fn recovery_action_permitted(action: &str, run_actions_enabled: bool) -> bool {
    run_actions_enabled || !is_recovery_action(action)
}

/// The handoff action: allow-listed, but only for a Controller that advertised
/// [`crate::remote::protocol::FEATURE_HANDOFF`].
pub const HANDOFF_ACTIONS: [&str; 1] = ["handoff_run"];

/// Whether `action` is one of the [`HANDOFF_ACTIONS`].
pub fn is_handoff_action(action: &str) -> bool {
    HANDOFF_ACTIONS.contains(&action)
}

/// Whether a session may run `action` given its negotiated `handoff` flag.
pub fn handoff_action_permitted(action: &str, handoff_enabled: bool) -> bool {
    handoff_enabled || !is_handoff_action(action)
}

/// The Delivery Radar actions: allow-listed, but only for a Controller that
/// advertised [`crate::remote::protocol::FEATURE_RADAR`].
pub const RADAR_ACTIONS: [&str; 3] = ["radar_list", "radar_refresh", "radar_settings_set"];

/// Whether `action` is one of the [`RADAR_ACTIONS`].
pub fn is_radar_action(action: &str) -> bool {
    RADAR_ACTIONS.contains(&action)
}

/// Whether a session may run `action` given its negotiated `radar` flag.
pub fn radar_action_permitted(action: &str, radar_enabled: bool) -> bool {
    radar_enabled || !is_radar_action(action)
}

/// The GitHub mention actions: allow-listed, but only for a Controller that
/// advertised [`crate::remote::protocol::FEATURE_MENTIONS`].
pub const MENTION_ACTIONS: [&str; 13] = [
    "mentions_list",
    "mentions_refresh",
    "mention_check_start",
    "mention_dismiss",
    "mention_mark_read",
    "mention_set_category",
    "mention_mute",
    "mention_unmute",
    "mention_mutes_list",
    "mentions_set_lookback",
    "mentions_set_ai_triage",
    "mention_prompt_get",
    "mention_prompt_set",
];

/// Whether `action` is one of the [`MENTION_ACTIONS`].
pub fn is_mention_action(action: &str) -> bool {
    MENTION_ACTIONS.contains(&action)
}

/// Whether a session may run `action` given its negotiated `mentions` flag.
pub fn mention_action_permitted(action: &str, mentions_enabled: bool) -> bool {
    mentions_enabled || !is_mention_action(action)
}

/// The Slack thread actions: allow-listed, but only for a Controller that
/// advertised [`crate::remote::protocol::FEATURE_SLACK`].
pub const SLACK_ACTIONS: [&str; 17] = [
    "slack_threads_list",
    "slack_thread_get",
    "slack_thread_reply",
    "slack_thread_refresh",
    "slack_thread_start_session",
    "slack_thread_rename",
    "slack_thread_set_project",
    "slack_thread_retranslate",
    "slack_thread_add",
    "slack_thread_delete",
    "slack_reply_translate",
    "slack_customers_list",
    "slack_customer_mark",
    "slack_customer_unmark",
    "slack_token_status",
    "slack_file_get",
    "slack_translate_thread",
];

/// Whether `action` is one of the [`SLACK_ACTIONS`].
pub fn is_slack_action(action: &str) -> bool {
    SLACK_ACTIONS.contains(&action)
}

/// Whether a session may run `action` given its negotiated `slack_threads` flag.
pub fn slack_action_permitted(action: &str, slack_enabled: bool) -> bool {
    slack_enabled || !is_slack_action(action)
}

/// The process actions: allow-listed, but only for a Controller that
/// advertised [`crate::remote::protocol::FEATURE_PROCESSES`].
pub const PROCESS_ACTIONS: [&str; 4] = [
    "list_processes",
    "kill_process",
    "kill_pid",
    "cleanup_leftovers",
];

/// Whether `action` is one of the [`PROCESS_ACTIONS`].
pub fn is_process_action(action: &str) -> bool {
    PROCESS_ACTIONS.contains(&action)
}

/// Whether a session may run `action` given its negotiated `processes` flag.
pub fn process_action_permitted(action: &str, processes_enabled: bool) -> bool {
    processes_enabled || !is_process_action(action)
}

/// The linked-session actions (host feature
/// [`crate::remote::protocol::FEATURE_LINKED_SESSIONS`]): list a target's
/// linked sessions, unlink one, start a new session linked to a note / todo;
/// and (host feature [`crate::remote::protocol::FEATURE_RUN_LINKS`]) link a
/// target to a session, list what a session is linked to. What they may touch
/// depends on the target (`link_kind`), so the gate is
/// [`link_action_permitted`], checked once the payload is parsed;
/// `run_links_list` names no target and only needs `multi_run`.
pub const LINK_ACTIONS: [&str; 5] = [
    "linked_runs_list",
    "linked_run_unlink",
    "item_start_session",
    "linked_run_link",
    "run_links_list",
];

/// Whether `action` is one of the [`LINK_ACTIONS`].
pub fn is_link_action(action: &str) -> bool {
    LINK_ACTIONS.contains(&action)
}

/// Whether a session may run a link `action` on a `link_kind` target: Slack
/// threads need the negotiated `slack_threads` flag, notes and todos `data`;
/// starting a session is for notes / todos only (a thread's goes through
/// `slack_thread_start_session`) and, like opening any other run, needs
/// `multi_run`. An unknown kind is refused.
pub fn link_action_permitted(
    action: &str,
    link_kind: &str,
    data: bool,
    slack: bool,
    multi_run: bool,
) -> bool {
    let target_ok = match link_kind {
        "slack" => slack && action != "item_start_session",
        "note" | "todo" => data,
        _ => false,
    };
    target_ok && multi_run
}

/// Whether `action` is in the frozen allow-list (AC-12).
pub fn is_allowed_action(action: &str) -> bool {
    ALLOW_LIST.contains(&action)
}

/// Actions that only READ Host state — they cannot start, stop, answer or
/// reconfigure anything, so they are not what BR-017 exists to cap.
///
/// Browsing costs the Controller several of these per screen (opening a run
/// asks for the list, history, meta, usage and files). Charging them to the 30/min command
/// budget would make normal navigation trip the abuse limiter.
pub const READ_ONLY_ACTIONS: [&str; 52] = [
    "request_history",
    "list_runs",
    "list_projects",
    "list_slash_commands",
    "list_engine_models",
    "list_project_files",
    "list_plan_usage",
    "list_saved_prompts",
    // Navigation: changes only what this session streams, never run state.
    "open_run",
    "close_run",
    "list_pending",
    // Only stamps a run's read state.
    "run_seen",
    // Data browsing. Their writes (add / update / toggle / delete / set) stay
    // on the 30/min command budget.
    "todo_list",
    "note_list",
    "note_search",
    "project_toggles_get",
    "note_get",
    // Focus settings read; writing them stays on the command budget.
    "focus_settings_get",
    // Push: reading the VAPID key, and the phone saying it went to / came back
    // from the background (fires on every app switch). Subscribing, removing
    // and test sends stay on the command budget.
    "push_config",
    "push_visibility",
    // The cached PR inbox. A refresh (GitHub fetches) and starting a review
    // stay on the command budget.
    "pr_inbox_list",
    // The cached My PRs list. A refresh stays on the command budget.
    "my_prs_list",
    // A review prompt as its editor shows it. Saving one stays on the command
    // budget, like the interval.
    "pr_prompt_get",
    // A conductor's worker list. Stopping a worker and the cap stay on the
    // command budget.
    "conductor_workers_list",
    // Opening a file the session touched.
    "read_project_file",
    // Delivery Radar snapshot list (read-only; snapshots are written by the desktop).
    "radar_list",
    // Mentions browsing. A refresh (GitHub fetches) and starting a session
    // stay on the command budget.
    "mentions_list",
    // The muted list (Filter & display). Mark read, move, mute and unmute stay
    // on the command budget.
    "mention_mutes_list",
    // The check prompt as its editor shows it (saving stays on the budget).
    "mention_prompt_get",
    // Slack thread browsing (opening a thread also marks it seen, as on the
    // desktop). Reply, refresh, rename, project, retranslate, add and session
    // start stay on the command budget.
    "slack_threads_list",
    "slack_thread_get",
    // The customer list, whether a token is set up, and a thread's images
    // (one request per image as a thread opens). Delete, translate and
    // (un)marking a customer stay on the command budget.
    "slack_customers_list",
    "slack_token_status",
    "slack_file_get",
    // Listing processes is a pure read; kill stays on the command budget.
    "list_processes",
    // A target's linked sessions, and a session's linked items. Linking,
    // unlinking and starting a session stay on the command budget.
    "linked_runs_list",
    // Dashboard History pages and a run's log. Protect, refetch, mark read /
    // unread and Clear all stay on the command budget.
    "run_history_list",
    "run_log_read",
    // The repos a pasted issue / PR link may name. The fetch itself (GitHub /
    // GitLab calls, a new run) stays on the command budget.
    "run_fetch_repos",
    // The editable settings and the paired devices; writes stay on the
    // command budget.
    "app_settings_get",
    "devices_list",
    "run_links_list",
    // `run_tool_result` scans a whole run log (up to its size) per call: it
    // stays on the command budget.
    // The prompt index: its scan is cached per log and only extended as the
    // log grows, so a re-request costs what was appended.
    "run_prompt_index",
    // A project's settings. Every project admin write (and `project_detect`,
    // which walks the disk) stays on the command budget.
    "project_settings_get",
    // The Skills & Rules library's reads (lists, an item, a skill file, a
    // group's members). Every write, import and export stays on the command
    // budget.
    "library_list",
    "library_get",
    "skill_file_read",
    "library_group_members_get",
    // The MCP servers list; every write and a connection test stay on the
    // command budget.
    "mcp_list",
    // The settings mirror snapshot (labels / counts only). The four write
    // actions (set_default_engine etc.) stay on the command budget.
    "settings_snapshot",
    // Engine state snapshot — path stripped, install/gc/uninstall are desktop-only.
    "engines.status",
    // The interrupted sessions list. Resume and dismiss stay on the command
    // budget.
    "interrupted_runs_list",
];

/// Whether `action` only reads state (and so uses the browse budget).
pub fn is_read_only_action(action: &str) -> bool {
    READ_ONLY_ACTIONS.contains(&action)
}

/// Cap for read-only browse traffic, per minute. Generous enough for fluid
/// navigation, still bounded so a broken client cannot spin the Host.
pub const READ_RATE_LIMIT: u32 = 120;

/// The two per-Controller budgets, picked by action class.
///
/// Keeping them separate means a burst of browsing can never starve the budget
/// that actually guards run execution (BR-017/AC-18).
pub struct CommandRateLimiter {
    mutating: RateLimiter,
    read_only: RateLimiter,
}

impl CommandRateLimiter {
    pub fn new(now: Instant) -> Self {
        CommandRateLimiter {
            mutating: RateLimiter::new(now),
            read_only: RateLimiter::with_limits(READ_RATE_LIMIT, CMD_RATE_WINDOW, now),
        }
    }

    /// Charge `action` to its bucket. `false` means over cap (block + audit).
    pub fn allow(&mut self, action: &str, now: Instant) -> bool {
        if is_read_only_action(action) {
            self.read_only.allow(now)
        } else {
            self.mutating.allow(now)
        }
    }
}

/// Map a remote permission decision string onto the internal
/// `respond_permission` decision (`allow`/`deny`) plus its `remember` flag
/// (BR-016/SEC-011).
///
/// A Controller must be explicit about scope: `allow_once`/`deny_once` answer
/// this request only; `allow_always`/`deny_always` take the same "remember"
/// path as the desktop's Always buttons (standing per-project choice + the
/// engine's session cache). Plain `allow`/`deny` and anything else are refused
/// (AC-17).
pub fn map_remote_decision(decision: &str) -> Result<(&'static str, bool), RejectReason> {
    match decision {
        "allow_once" => Ok(("allow", false)),
        "deny_once" => Ok(("deny", false)),
        "allow_always" => Ok(("allow", true)),
        "deny_always" => Ok(("deny", true)),
        _ => Err(RejectReason::BadDecision),
    }
}

/// Machine-readable rejection reasons written to the audit log (never a secret).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    /// Action not in the allow-list (AC-12).
    NotAllowed,
    /// Decision string was not a recognized one-time decision.
    BadDecision,
    /// `request_id` already answered (AC-10).
    Duplicate,
    /// Over the per-minute command cap (AC-18).
    RateLimited,
    /// Malformed payload (missing/blank required field).
    Malformed,
    /// No authenticated session for this room (retained for completeness; the
    /// OTP gate now rejects unauthenticated frames before the handler runs).
    #[allow(dead_code)]
    Unauthorized,
    /// Command carried a run_id that is not the single bound session run.
    WrongRun,
    /// A data action named a todo / note / project / switch that does not exist.
    NotFound,
    /// Always (allow_always / deny_always) on a once-only broker prompt.
    RememberNotAllowed,
    /// A run action on a protected run (or a tree holding one).
    Protected,
    /// A run action that needs the run (and its workers) stopped first.
    RunActive,
    /// A run action failed on the Host; the detail stays in the Host's log.
    ActionFailed,
    /// The same `client_msg_id` is still being delivered: not accepted (yet),
    /// the Controller keeps the message and retries.
    InFlight,
    /// A turn refused by the run-budget guardrail (the engine's plan window
    /// is over its limit); the Controller may ask the user and re-send with
    /// `override_budget` (host feature `budget_override`).
    OverBudget,
    /// A turn rejected because the required engine is not ready.
    /// `0` is [`crate::engines::EngineError::code`] — a stable `engine_*` string.
    Engine(&'static str),
}

impl RejectReason {
    /// Stable wire/audit string.
    pub fn as_str(self) -> &'static str {
        match self {
            RejectReason::NotAllowed => "action_not_allowed",
            RejectReason::BadDecision => "bad_decision",
            RejectReason::Duplicate => "duplicate_request",
            RejectReason::RateLimited => "rate_limited",
            RejectReason::Malformed => "malformed",
            RejectReason::Unauthorized => "unauthorized",
            RejectReason::WrongRun => "wrong_run",
            RejectReason::NotFound => "not_found",
            RejectReason::RememberNotAllowed => "remember_not_allowed",
            RejectReason::Protected => "protected",
            RejectReason::RunActive => "run_active",
            RejectReason::ActionFailed => "action_failed",
            RejectReason::InFlight => "in_flight",
            RejectReason::OverBudget => "over_budget",
            RejectReason::Engine(code) => code,
        }
    }
}

/// How many distinct `request_id`s one connection remembers. Beyond this the
/// OLDEST claim is forgotten so a long-lived session cannot grow without bound.
///
/// A forgotten id is only reachable by a Controller re-sending a response for a
/// permission request that is already 512 requests old — by then the sidecar has
/// long since timed the request out, so the re-send is refused downstream
/// anyway. The cap trades an unreachable edge of AC-10 for a hard memory bound.
pub const IDEMPOTENCY_CAPACITY: usize = 512;

/// Idempotency guard for `respond_permission` (BR-009/AC-10).
///
/// Records every `request_id` already answered so a duplicate (arriving from the
/// same Controller, or racing an answer the Owner already gave at the Host) is
/// dropped rather than re-applied. Bounded to [`IDEMPOTENCY_CAPACITY`] entries,
/// evicting oldest-first.
pub struct IdempotencyGuard {
    seen: HashSet<String>,
    /// Claim order, oldest at the front — the eviction queue.
    order: VecDeque<String>,
    capacity: usize,
    /// Messages (`client_msg_id`) being delivered right now: a re-send that
    /// arrives meanwhile must neither run twice nor be acked as delivered.
    in_flight: HashSet<String>,
    /// What a delivered message created (a run or item id), so a re-send can
    /// be answered with it. Evicted together with `seen`.
    results: HashMap<String, String>,
}

/// Where a `client_msg_id` stands when a send for it arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageClaim {
    /// First sight (or a retry after a failed delivery): deliver it now.
    Fresh,
    /// Another send of it is still being delivered.
    InFlight,
    /// Already delivered: ack again, do not re-apply.
    Delivered,
}

impl Default for IdempotencyGuard {
    fn default() -> Self {
        Self::with_capacity(IDEMPOTENCY_CAPACITY)
    }
}

impl IdempotencyGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// Construct with an explicit capacity (used by tests).
    pub fn with_capacity(capacity: usize) -> Self {
        IdempotencyGuard {
            seen: HashSet::new(),
            order: VecDeque::new(),
            capacity: capacity.max(1),
            in_flight: HashSet::new(),
            results: HashMap::new(),
        }
    }

    /// Start delivering message `key` (see [`MessageClaim`]). A `Fresh` claim
    /// must be closed with [`Self::finish_message`].
    pub fn begin_message(&mut self, key: &str) -> MessageClaim {
        if self.in_flight.contains(key) {
            MessageClaim::InFlight
        } else if self.seen.contains(key) {
            MessageClaim::Delivered
        } else {
            self.in_flight.insert(key.to_string());
            MessageClaim::Fresh
        }
    }

    /// Delivery of `key` ended: remembered when it went through, forgotten
    /// (so a retry runs) when it did not.
    pub fn finish_message(&mut self, key: &str, delivered: bool) {
        self.in_flight.remove(key);
        if delivered {
            self.claim(key);
        }
    }

    /// [`Self::finish_message`] for a delivery that created something: its id
    /// is kept for [`Self::delivered_result`].
    pub fn finish_message_with(&mut self, key: &str, result: Option<&str>) {
        let delivered = result.is_some();
        self.finish_message(key, delivered);
        if let Some(id) = result {
            if self.seen.contains(key) {
                self.results.insert(key.to_string(), id.to_string());
            }
        }
    }

    /// The id a delivered message created, if it recorded one.
    pub fn delivered_result(&self, key: &str) -> Option<String> {
        self.results.get(key).cloned()
    }

    /// Try to claim `request_id`. Returns `true` on the FIRST call for that id
    /// (proceed), `false` on every later call (duplicate — drop, AC-10).
    pub fn claim(&mut self, request_id: &str) -> bool {
        if !self.seen.insert(request_id.to_string()) {
            return false;
        }
        self.order.push_back(request_id.to_string());
        while self.order.len() > self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.seen.remove(&oldest);
                self.results.remove(&oldest);
            }
        }
        true
    }

    /// Release a claim when delivery to the local permission resolver failed.
    ///
    /// A request is only idempotently complete after the sidecar/broker accepts
    /// the response. Keeping a failed claim would turn a transient delivery
    /// error into a permanent `duplicate_request` and make Deny/Allow impossible
    /// to retry.
    pub fn release(&mut self, request_id: &str) {
        if self.seen.remove(request_id) {
            self.order.retain(|id| id != request_id);
            self.results.remove(request_id);
        }
    }

    /// Whether `request_id` has already been answered. Exercised by the unit
    /// tests; kept as part of the guard's API surface.
    #[allow(dead_code)]
    pub fn is_seen(&self, request_id: &str) -> bool {
        self.seen.contains(request_id)
    }
}

/// Fixed-window rate limiter, 30 commands/minute per Controller (BR-017/AC-18).
///
/// Fixed window (reset on the minute boundary from first hit) is sufficient for
/// an anti-abuse cap and is trivial to reason about. Every REJECTED command
/// still gets audited by the caller.
pub struct RateLimiter {
    max: u32,
    window: Duration,
    window_start: Instant,
    count: u32,
}

impl RateLimiter {
    /// A limiter with the frozen defaults (30/min).
    pub fn new(now: Instant) -> Self {
        RateLimiter {
            max: CMD_RATE_LIMIT,
            window: CMD_RATE_WINDOW,
            window_start: now,
            count: 0,
        }
    }

    /// Construct with explicit limits (used by tests).
    #[allow(dead_code)]
    pub fn with_limits(max: u32, window: Duration, now: Instant) -> Self {
        RateLimiter {
            max,
            window,
            window_start: now,
            count: 0,
        }
    }

    /// Record one command attempt at `now`. Returns `true` if it is within the
    /// cap (allow), `false` if the cap is exceeded (block + audit, AC-18).
    pub fn allow(&mut self, now: Instant) -> bool {
        if now.duration_since(self.window_start) >= self.window {
            self.window_start = now;
            self.count = 0;
        }
        if self.count >= self.max {
            return false;
        }
        self.count += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- AC-12: allow-list ----
    #[test]
    fn allow_list_accepts_exactly_the_allowed_actions() {
        for a in [
            "respond_permission",
            "start_run",
            "request_history",
            "cancel_run",
            "send_chat_message",
            "set_run_meta",
            "set_run_model_pin",
            "list_runs",
            "list_projects",
            "list_slash_commands",
            "list_engine_models",
            "list_project_files",
            "list_plan_usage",
            "list_saved_prompts",
            "open_run",
            "close_run",
            "list_pending",
            "run_seen",
        ] {
            assert!(is_allowed_action(a), "{a} should be allowed");
        }
    }

    // ---- Data features (todos / notes / project switches) ----
    #[test]
    fn data_actions_are_allow_listed() {
        for a in [
            "todo_list",
            "todo_add",
            "todo_update",
            "todo_toggle",
            "todo_delete",
            "note_list",
            "note_search",
            "note_add",
            "note_update",
            "note_delete",
            "project_toggles_get",
            "project_toggle_set",
            "note_get",
        ] {
            assert!(is_allowed_action(a), "{a} should be allowed");
            assert!(is_data_action(a), "{a} is a data action");
        }
        for a in DATA_ACTIONS {
            assert!(is_allowed_action(a), "{a} must be allow-listed");
        }
        // Lookalikes stay refused.
        for a in [
            "todo_clear_done",
            "note_reorder",
            "secret_notes_list",
            "mcp_set_env",
            "Todo_list",
        ] {
            assert!(!is_allowed_action(a), "{a} must be rejected");
        }
    }

    #[test]
    fn data_actions_need_the_data_flag() {
        for a in DATA_ACTIONS {
            assert!(!data_action_permitted(a, false), "{a} needs the data flag");
            assert!(data_action_permitted(a, true));
        }
        // Run actions do not depend on the flag.
        for a in ["respond_permission", "start_run", "list_runs", "open_run"] {
            assert!(!is_data_action(a));
            assert!(data_action_permitted(a, false));
        }
    }

    // ---- Focus ----
    #[test]
    fn focus_actions_are_allow_listed_and_need_data_and_focus() {
        for a in FOCUS_ACTIONS {
            assert!(is_allowed_action(a), "{a} must be allow-listed");
            assert!(!is_data_action(a), "{a} is gated as Focus, not data");
            assert!(!is_push_action(a));
            assert!(!focus_action_permitted(a, false), "{a} needs data + focus");
            assert!(focus_action_permitted(a, true));
        }
        // Todo writes stay plain data actions (they work without focus).
        for a in [
            "todo_add",
            "todo_update",
            "todo_list",
            "respond_permission",
            "push_test",
        ] {
            assert!(
                focus_action_permitted(a, false),
                "{a} does not depend on focus"
            );
        }
        for a in [
            "focus_ai_run",
            "focus_settings_reset",
            "Focus_settings_get",
            "todo_start",
            "focus_take_open_todo",
        ] {
            assert!(!is_allowed_action(a), "{a} must be rejected");
        }
        // The phone's Focus board, analysis and day plan stay gone; Start with
        // AI and Suggest are back for the web Todos pane (in FOCUS_ACTIONS).
        for a in [
            "focus_board",
            "focus_ai_analyze",
            "focus_ai_plan_today",
            "focus_day_plan_get",
            "focus_plan_to_calendar",
            "focus_suggest_actual",
            "focus_calendar_refresh",
        ] {
            assert!(!is_allowed_action(a), "{a} was removed");
        }
        // The per-project worktree settings (base branch, setup command) are gone.
        assert!(!is_allowed_action("project_worktree_set"));
    }

    #[test]
    fn focus_reads_and_writes_use_the_right_budget() {
        assert!(is_read_only_action("focus_settings_get"), "it only reads");
        assert!(
            !is_read_only_action("focus_settings_set"),
            "it is on the command budget"
        );
    }

    #[test]
    fn engines_status_is_in_allow_and_read_only_lists() {
        assert!(is_allowed_action("engines.status"), "must be allow-listed");
        assert!(
            is_read_only_action("engines.status"),
            "must use the read budget"
        );
    }

    #[test]
    fn device_sync_actions_are_allowed_on_the_command_budget() {
        for a in crate::remote::device_sync::ACTIONS {
            assert!(is_allowed_action(a), "{a} must be allow-listed");
            assert!(!is_read_only_action(a), "{a} stays on the command budget");
        }
    }

    #[test]
    fn allow_list_has_no_duplicates() {
        let set: HashSet<&str> = ALLOW_LIST.iter().copied().collect();
        assert_eq!(set.len(), ALLOW_LIST.len());
        for a in DATA_ACTIONS
            .iter()
            .chain(FOCUS_ACTIONS.iter())
            .chain(PUSH_ACTIONS.iter())
            .chain(PR_ACTIONS.iter())
            .chain(RUN_ACTIONS.iter())
            .chain(RUN_MENU_ACTIONS.iter())
            .chain(RECOVERY_ACTIONS.iter())
            .chain(MENTION_ACTIONS.iter())
            .chain(SLACK_ACTIONS.iter())
        {
            assert!(is_allowed_action(a), "{a}");
        }
    }

    // ---- Web Push ----
    #[test]
    fn push_actions_are_allow_listed_and_gated() {
        for a in PUSH_ACTIONS {
            assert!(is_allowed_action(a), "{a} must be allow-listed");
            assert!(!push_action_permitted(a, false), "{a} needs the push flag");
            assert!(push_action_permitted(a, true));
            assert!(!is_data_action(a), "{a} is not a data action");
        }
        for a in ["respond_permission", "todo_list", "list_runs"] {
            assert!(
                push_action_permitted(a, false),
                "{a} does not depend on push"
            );
        }
        for a in ["push_send", "push_list", "Push_test", "push_set_events"] {
            assert!(!is_allowed_action(a), "{a} must be rejected");
        }
    }

    // ---- PR inbox ----
    #[test]
    fn pr_actions_are_allow_listed_and_gated() {
        for a in PR_ACTIONS {
            assert!(is_allowed_action(a), "{a} must be allow-listed");
            assert!(!pr_action_permitted(a, false), "{a} needs the pr flag");
            assert!(pr_action_permitted(a, true));
            assert!(!is_data_action(a) && !is_focus_action(a) && !is_push_action(a));
        }
        for a in ["respond_permission", "todo_list", "list_runs", "push_test"] {
            assert!(pr_action_permitted(a, false), "{a} does not depend on pr");
        }
        for a in [
            "pr_review_all",
            "pr_inbox_set_poll_minutes",
            "Pr_inbox_list",
            "pr_rereview_prompt_set",
        ] {
            assert!(!is_allowed_action(a), "{a} must be rejected");
        }
    }

    // ---- Conductor workers ----
    #[test]
    fn conductor_actions_are_allow_listed_and_budgeted() {
        for a in CONDUCTOR_ACTIONS {
            assert!(is_allowed_action(a), "{a} must be allow-listed");
            assert!(is_conductor_action(a));
            assert!(
                !is_data_action(a) && !is_focus_action(a) && !is_push_action(a) && !is_pr_action(a)
            );
        }
        assert!(is_read_only_action("conductor_workers_list"));
        for a in ["conductor_worker_cancel", "conductor_set_max_workers"] {
            assert!(!is_read_only_action(a), "{a} is on the command budget");
        }
        for a in [
            "conductor_spawn",
            "conductor_worker_send",
            "Conductor_workers_list",
        ] {
            assert!(!is_allowed_action(a), "{a} must be rejected");
        }
    }

    #[test]
    fn run_seen_is_browse_traffic() {
        assert!(
            is_read_only_action("run_seen"),
            "opening runs must not eat the command budget"
        );
    }

    // ---- GitHub mentions ----
    #[test]
    fn mention_actions_are_allow_listed_and_gated() {
        for a in MENTION_ACTIONS {
            assert!(is_allowed_action(a), "{a} must be allow-listed");
            assert!(
                !mention_action_permitted(a, false),
                "{a} needs the mentions flag"
            );
            assert!(mention_action_permitted(a, true));
            assert!(!is_data_action(a) && !is_pr_action(a) && !is_slack_action(a));
        }
        for a in [
            "mention_mark_unread",
            "mentions_set_lookback_days",
            "mention_set_prompt",
            "Mention_mute",
        ] {
            assert!(!is_allowed_action(a), "{a} must be rejected");
        }
    }

    #[test]
    fn mention_reads_and_writes_use_the_right_budget() {
        for a in ["mentions_list", "mention_mutes_list", "mention_prompt_get"] {
            assert!(is_read_only_action(a), "{a} only reads");
        }
        for a in [
            "mention_mark_read",
            "mention_set_category",
            "mention_mute",
            "mention_unmute",
            "mention_dismiss",
            "mentions_set_lookback",
            "mentions_set_ai_triage",
            "mention_prompt_set",
        ] {
            assert!(!is_read_only_action(a), "{a} is on the command budget");
        }
    }

    #[test]
    fn pr_reads_and_writes_use_the_right_budget() {
        assert!(
            is_read_only_action("pr_inbox_list"),
            "it only reads the cache"
        );
        assert!(
            is_read_only_action("pr_prompt_get"),
            "it only reads a setting"
        );
        assert!(
            is_read_only_action("my_prs_list"),
            "it only reads the cache"
        );
        for a in [
            "pr_inbox_refresh",
            "pr_review_start",
            "pr_review_again",
            "pr_inbox_set_poll",
            "pr_prompt_set",
            "my_prs_refresh",
        ] {
            assert!(!is_read_only_action(a), "{a} is on the command budget");
        }
    }

    // ---- Run lifecycle actions ----
    #[test]
    fn run_actions_are_allow_listed_and_gated() {
        for a in RUN_ACTIONS {
            assert!(is_allowed_action(a), "{a} must be allow-listed");
            assert!(
                !run_action_permitted(a, false),
                "{a} needs the run_actions flag"
            );
            assert!(run_action_permitted(a, true));
        }
        for a in [
            "respond_permission",
            "todo_list",
            "list_runs",
            "push_test",
            "pr_inbox_list",
        ] {
            assert!(
                run_action_permitted(a, false),
                "{a} does not depend on run_actions"
            );
        }
        for a in ["run_Rename", "run_DELETE", "rerun_run", "delete_run"] {
            assert!(
                !is_allowed_action(a),
                "{a} must be rejected (case-sensitive / wrong spelling)"
            );
        }
    }

    #[test]
    fn run_menu_actions_are_allow_listed_gated_and_budgeted() {
        for a in RUN_MENU_ACTIONS {
            assert!(is_allowed_action(a), "{a} must be allow-listed");
            assert!(
                !run_menu_action_permitted(a, false),
                "{a} needs the run_actions flag"
            );
            assert!(run_menu_action_permitted(a, true));
        }
        for a in ["list_runs", "run_rename", "todo_list"] {
            assert!(
                run_menu_action_permitted(a, false),
                "{a} does not depend on the run menu"
            );
        }
        // Browsing History and reading a log are reads; everything else changes runs.
        for a in ["run_history_list", "run_log_read"] {
            assert!(is_read_only_action(a), "{a} is browse traffic");
        }
        for a in [
            "run_set_protected",
            "run_refetch",
            "runs_mark_all_seen",
            "runs_mark_unread",
            "runs_clear_all",
        ] {
            assert!(!is_read_only_action(a), "{a} stays on the command budget");
        }
    }

    #[test]
    fn run_fetch_actions_are_allow_listed_gated_and_budgeted() {
        for a in RUN_FETCH_ACTIONS {
            assert!(is_allowed_action(a), "{a} must be allow-listed");
            assert!(
                !run_fetch_action_permitted(a, false),
                "{a} needs the run_actions flag"
            );
            assert!(run_fetch_action_permitted(a, true));
        }
        for a in ["list_runs", "run_refetch", "todo_list"] {
            assert!(
                run_fetch_action_permitted(a, false),
                "{a} does not depend on the fetch"
            );
        }
        assert!(
            is_read_only_action("run_fetch_repos"),
            "listing repos is browse traffic"
        );
        assert!(
            !is_read_only_action("run_fetch"),
            "a fetch stays on the command budget"
        );
    }

    #[test]
    fn recovery_actions_are_allow_listed_gated_and_budgeted() {
        for a in RECOVERY_ACTIONS {
            assert!(is_allowed_action(a), "{a} must be allow-listed");
            assert!(
                !recovery_action_permitted(a, false),
                "{a} needs the run_actions flag"
            );
            assert!(recovery_action_permitted(a, true));
        }
        for a in ["list_runs", "run_rename", "todo_list"] {
            assert!(
                recovery_action_permitted(a, false),
                "{a} does not depend on recovery"
            );
        }
        assert!(
            is_read_only_action("interrupted_runs_list"),
            "listing is browse traffic"
        );
        for a in ["interrupted_runs_resume", "interrupted_runs_dismiss"] {
            assert!(!is_read_only_action(a), "{a} stays on the command budget");
        }
        for a in [
            "resume_interrupted_runs",
            "dismiss_interrupted_runs",
            "list_interrupted_runs",
        ] {
            assert!(
                !is_allowed_action(a),
                "{a}: the desktop command names are not Host actions"
            );
        }
    }

    #[test]
    fn push_reads_and_writes_use_the_right_budget() {
        assert!(is_read_only_action("push_config"));
        assert!(is_read_only_action("push_visibility"));
        for a in [
            "push_subscribe",
            "push_unsubscribe",
            "push_test",
            "push_events_set",
        ] {
            assert!(!is_read_only_action(a), "{a} is on the command budget");
        }
    }

    #[test]
    fn project_admin_actions_need_data_and_only_the_settings_read_is_cheap() {
        for a in PROJECT_ADMIN_ACTIONS {
            assert!(is_allowed_action(a), "{a} is allow-listed");
            assert!(
                !project_admin_action_permitted(a, false, true),
                "{a} needs the data flag"
            );
            assert!(
                !project_admin_action_permitted(a, true, false),
                "{a} needs multi_run"
            );
            assert!(project_admin_action_permitted(a, true, true));
            assert!(!is_data_action(a), "{a} has its own dispatcher");
            assert_eq!(
                is_read_only_action(a),
                a == "project_settings_get",
                "{a} budget"
            );
        }
        assert!(project_admin_action_permitted(
            "list_projects",
            false,
            false
        ));
        // A tool call's full output scans a whole run log: command budget.
        assert!(!is_read_only_action("run_tool_result"));
    }

    #[test]
    fn the_prompt_index_is_an_ungated_read() {
        assert!(is_allowed_action("run_prompt_index"));
        // Cached and extended incrementally: the browse budget, like history.
        assert!(is_read_only_action("run_prompt_index"));
        assert!(!is_data_action("run_prompt_index"));
        assert!(!is_run_action("run_prompt_index"));
    }

    #[test]
    fn data_reads_and_writes_use_the_right_budget() {
        for a in [
            "todo_list",
            "note_list",
            "note_search",
            "project_toggles_get",
            "note_get",
        ] {
            assert!(is_read_only_action(a), "{a} only reads");
        }
        for a in [
            "todo_add",
            "todo_update",
            "todo_toggle",
            "todo_delete",
            "note_add",
            "note_update",
            "note_delete",
            "project_toggle_set",
        ] {
            assert!(!is_read_only_action(a), "{a} changes state");
        }
    }

    #[test]
    fn allow_list_rejects_anything_else() {
        for a in [
            "",
            "open_terminal",
            "read_file",
            "delete_run",         // removed in the single-run redesign
            "RESPOND_PERMISSION", // case-sensitive
            "start_run ",         // trailing space is a different string
        ] {
            assert!(!is_allowed_action(a), "{a} must be rejected");
        }
    }

    // ---- AC-17: explicit-scope decisions only ----
    #[test]
    fn remote_decision_maps_once_variants() {
        assert_eq!(map_remote_decision("allow_once"), Ok(("allow", false)));
        assert_eq!(map_remote_decision("deny_once"), Ok(("deny", false)));
    }

    #[test]
    fn remote_decision_maps_always_variants_to_remember() {
        assert_eq!(map_remote_decision("allow_always"), Ok(("allow", true)));
        assert_eq!(map_remote_decision("deny_always"), Ok(("deny", true)));
    }

    #[test]
    fn remote_decision_rejects_bare_and_unknown() {
        // Even plain allow/deny must name their scope from remote.
        assert_eq!(map_remote_decision("allow"), Err(RejectReason::BadDecision));
        assert_eq!(map_remote_decision("deny"), Err(RejectReason::BadDecision));
        assert_eq!(map_remote_decision("ask"), Err(RejectReason::BadDecision));
        assert_eq!(map_remote_decision(""), Err(RejectReason::BadDecision));
    }

    // ---- AC-10: idempotency ----
    #[test]
    fn idempotency_claims_once_then_drops_duplicates() {
        let mut g = IdempotencyGuard::new();
        assert!(g.claim("p_9"), "first claim proceeds");
        assert!(!g.claim("p_9"), "second claim is a duplicate");
        assert!(!g.claim("p_9"), "still a duplicate");
        assert!(g.is_seen("p_9"));
        assert!(g.claim("p_10"), "a different id is independent");
    }

    #[test]
    fn failed_delivery_can_release_idempotency_claim_for_retry() {
        let mut g = IdempotencyGuard::new();
        assert!(g.claim("p_retry"));
        g.release("p_retry");
        assert!(!g.is_seen("p_retry"));
        assert!(
            g.claim("p_retry"),
            "a failed delivery must remain retryable"
        );
    }

    #[test]
    fn idempotency_evicts_oldest_past_capacity() {
        let mut g = IdempotencyGuard::with_capacity(3);
        for id in ["a", "b", "c"] {
            assert!(g.claim(id));
        }
        // "d" pushes "a" out of the window.
        assert!(g.claim("d"));
        assert!(!g.is_seen("a"), "oldest claim is evicted");
        for id in ["b", "c", "d"] {
            assert!(g.is_seen(id), "{id} must still be remembered");
        }
        // Within the window duplicates are still refused.
        assert!(!g.claim("b"));
    }

    #[test]
    fn idempotency_memory_is_bounded_under_churn() {
        let mut g = IdempotencyGuard::with_capacity(8);
        for i in 0..1_000 {
            assert!(g.claim(&format!("p_{i}")), "every fresh id is claimable");
        }
        assert_eq!(g.seen.len(), 8);
        assert_eq!(g.order.len(), 8);
    }

    #[test]
    fn a_message_resent_while_in_flight_is_neither_rerun_nor_acked() {
        let mut g = IdempotencyGuard::new();
        assert_eq!(g.begin_message("msg:a"), MessageClaim::Fresh);
        assert_eq!(
            g.begin_message("msg:a"),
            MessageClaim::InFlight,
            "still delivering"
        );
        g.finish_message("msg:a", true);
        assert_eq!(g.begin_message("msg:a"), MessageClaim::Delivered);
        assert_eq!(g.begin_message("msg:a"), MessageClaim::Delivered);
    }

    #[test]
    fn a_delivered_message_keeps_what_it_created() {
        let mut g = IdempotencyGuard::with_capacity(1);
        assert_eq!(g.begin_message("start:a"), MessageClaim::Fresh);
        g.finish_message_with("start:a", Some("run-1"));
        assert_eq!(g.begin_message("start:a"), MessageClaim::Delivered);
        assert_eq!(g.delivered_result("start:a").as_deref(), Some("run-1"));
        // A failed one records nothing and stays retryable.
        assert_eq!(g.begin_message("start:b"), MessageClaim::Fresh);
        g.finish_message_with("start:b", None);
        assert_eq!(g.delivered_result("start:b"), None);
        assert_eq!(g.begin_message("start:b"), MessageClaim::Fresh);
        // Evicted with its claim.
        g.finish_message_with("start:b", Some("run-2"));
        assert_eq!(g.delivered_result("start:a"), None);
        assert_eq!(g.delivered_result("start:b").as_deref(), Some("run-2"));
    }

    #[test]
    fn a_failed_delivery_can_be_retried() {
        let mut g = IdempotencyGuard::new();
        assert_eq!(g.begin_message("msg:b"), MessageClaim::Fresh);
        g.finish_message("msg:b", false);
        assert_eq!(g.begin_message("msg:b"), MessageClaim::Fresh);
    }

    #[test]
    fn release_keeps_eviction_queue_in_sync() {
        let mut g = IdempotencyGuard::with_capacity(2);
        assert!(g.claim("a"));
        g.release("a");
        // Without pruning the queue, "a" would still occupy a slot and evict "b"
        // as soon as "c" arrived.
        assert!(g.claim("b"));
        assert!(g.claim("c"));
        assert!(g.is_seen("b"), "b must survive — a's slot was reclaimed");
        assert!(g.is_seen("c"));
    }

    // ---- AC-18: rate-limit 30/min ----
    #[test]
    fn rate_limiter_allows_up_to_max_then_blocks() {
        let t0 = Instant::now();
        let mut rl = RateLimiter::new(t0);
        for i in 0..CMD_RATE_LIMIT {
            assert!(rl.allow(t0), "command {i} within cap should pass");
        }
        // 31st command inside the same window is blocked.
        assert!(!rl.allow(t0), "over-cap command must be blocked");
        assert!(!rl.allow(t0), "still blocked");
    }

    // ---- Split budgets: browsing must not starve execution ----
    #[test]
    fn read_only_actions_are_classified_apart_from_mutating_ones() {
        for a in READ_ONLY_ACTIONS {
            assert!(is_read_only_action(a), "{a} is a read");
            assert!(is_allowed_action(a), "{a} must still be allow-listed");
        }
        for a in [
            "respond_permission",
            "start_run",
            "cancel_run",
            "send_chat_message",
            "set_run_meta",
            "set_run_model_pin",
            // Spawn / stop a process: on the command budget.
            "prewarm_run",
            "release_prewarm",
        ] {
            assert!(!is_read_only_action(a), "{a} mutates run state");
            assert!(is_allowed_action(a), "{a} is allow-listed");
        }
    }

    #[test]
    fn browsing_cannot_exhaust_the_command_budget() {
        let t0 = Instant::now();
        let mut rl = CommandRateLimiter::new(t0);
        // Saturate the browse budget.
        for _ in 0..READ_RATE_LIMIT {
            assert!(rl.allow("list_runs", t0));
        }
        assert!(!rl.allow("list_runs", t0), "browse budget is capped");
        // The command budget is untouched — this is the whole point.
        for _ in 0..CMD_RATE_LIMIT {
            assert!(rl.allow("start_run", t0), "commands still flow");
        }
        assert!(
            !rl.allow("start_run", t0),
            "BR-017 still enforced at 30/min"
        );
    }

    #[test]
    fn an_exhausted_command_budget_does_not_block_browsing() {
        let t0 = Instant::now();
        let mut rl = CommandRateLimiter::new(t0);
        for _ in 0..CMD_RATE_LIMIT {
            assert!(rl.allow("send_chat_message", t0));
        }
        assert!(!rl.allow("send_chat_message", t0));
        assert!(
            rl.allow("request_history", t0),
            "reads use their own bucket"
        );
    }

    #[test]
    fn rate_limiter_resets_after_window() {
        let t0 = Instant::now();
        let mut rl = RateLimiter::with_limits(3, Duration::from_secs(60), t0);
        assert!(rl.allow(t0));
        assert!(rl.allow(t0));
        assert!(rl.allow(t0));
        assert!(!rl.allow(t0), "cap reached");
        // Advance past the window → counter resets.
        let t1 = t0 + Duration::from_secs(61);
        assert!(rl.allow(t1), "new window allows again");
        assert!(rl.allow(t1));
    }
}
