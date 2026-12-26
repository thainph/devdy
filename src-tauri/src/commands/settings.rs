use crate::db::Db;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use tauri::State;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct AppSettings {
    pub default_engine: String,
    /// Default model for Claude runs (SDK alias: ""=engine default, opus, sonnet, haiku).
    pub claude_model: String,
    /// Default model for Codex runs ("" = engine default, e.g. gpt-5-codex, gpt-5).
    pub codex_model: String,
    pub extra_args: String,
    pub theme: String,
    /// UI language: "en" (default) | "vi".
    pub language: String,
    /// Named color palette: "default" or an id from `src/lib/colorThemes.ts`.
    pub color_theme: String,
    /// Opaque surfaces, no backdrop blur: "system" (default, follows the OS
    /// Reduce transparency / Increase contrast) | "on" | "off".
    pub reduce_transparency: String,
    /// Whole-window zoom of every Devdy window (webview zoom), in percent:
    /// "90" | "100" (default) | "110" | "125" | "150". Read by the frontend only
    /// (`src/lib/uiScale.ts`).
    pub ui_scale: String,
    /// Body size of agent output / markdown / Slack messages, in px:
    /// "13" | "14" | "15" (default) | "16" | "17" | "18". Read by the frontend only.
    pub reading_text_size: String,
    /// User's reusable prompt library, stored as a JSON array of
    /// `{ id, title, body }`. Defaults to `"[]"`. The UI owns the shape; the
    /// backend only round-trips the string.
    pub saved_prompts: String,
    pub default_permission_mode: String,
    /// Terminal app to open a project folder with ("terminal" = macOS Terminal.app, "iterm").
    pub terminal_app: String,
    /// Context-window meter: warn threshold as a percent string, e.g. "80".
    pub context_warn_percent: String,
    /// Context-window limit override in tokens ("" = auto-resolve from model).
    pub context_limit_override: String,
    /// Block new runs when the rolling 5h plan window reaches this percent
    /// ("" = don't enforce the 5h window).
    pub budget_5h_percent: String,
    /// Block new runs when the weekly plan window reaches this percent
    /// ("" = don't enforce the weekly window).
    pub budget_week_percent: String,
    /// Auto-balance the default Claude account across managed accounts, so plan
    /// usage spreads instead of hammering one login. "true" (default) | "false".
    /// When on, new runs that aren't pinned to a project/account follow whichever
    /// account the balancer keeps as default.
    pub claude_auto_balance: String,
    /// Minimum minutes between two automatic default-account swaps (cooldown).
    /// Default "10". Prevents thrashing when many runs finish close together.
    pub claude_auto_balance_min_swap_minutes: String,
    /// Only auto-swap the default when the lightest account's load is at least
    /// this many points below the current default's (hysteresis). Default "10".
    pub claude_auto_balance_swap_threshold_pct: String,
    /// Auto-balance the default Codex account across managed accounts.
    /// "true" (default) | "false". Same semantics as `claude_auto_balance`.
    pub codex_auto_balance: String,
    /// Minimum minutes between two automatic Codex default-account swaps. Default "10".
    pub codex_auto_balance_min_swap_minutes: String,
    /// Swap threshold for Codex auto-balance (% gap). Default "10".
    pub codex_auto_balance_swap_threshold_pct: String,
    /// Engine used by the "translate selection" feature ("claude" | "codex").
    pub translate_engine: String,
    /// Model used for translations ("" = a fast default, e.g. haiku for Claude).
    pub translate_model: String,
    /// Default target language for translations (code or name, e.g. "vi").
    pub translate_target_lang: String,
    /// Translation style: "natural" | "literal" | "technical" | "formal" | "casual".
    pub translate_style: String,
    /// Saved Slack threads: translate new messages as part of every fetch.
    /// "true" (default) | "false". Read when a job reaches its translation.
    #[serde(rename = "slackAutoTranslate")]
    pub slack_auto_translate: String,
    /// Same for saved Discord threads. "false" (default) | "true".
    #[serde(rename = "discordAutoTranslate")]
    pub discord_auto_translate: String,
    /// Inject the built-in `devdy` MCP server (notes + session recall + project
    /// context + VPS) into every run. "true" (default) | "false".
    pub mcp_builtin_devdy_enabled: String,
    /// Inject the built-in `google` MCP server when an account is connected.
    /// "true" (default) | "false".
    pub mcp_builtin_google_enabled: String,
    /// "Only use Devdy-managed MCP servers": Claude runs pass `strictMcpConfig`
    /// so `.mcp.json`, user-settings and plugin MCP servers are not loaded.
    /// "false" (default) | "true". Read by `mcp::strict_mcp_config_enabled`.
    pub mcp_strict_config: String,
    /// What quitting does while sessions or leftover background processes are
    /// still running: "ask" (default) | "stop_all" | "keep_leftovers". Read by
    /// `procs::quit`.
    pub quit_background_policy: String,
    /// Where screens like the PR Inbox, Calendar, Slack threads, Todos / Notes
    /// and file viewers open: "auto" (default — a tab in the main window on one
    /// monitor, their own window on a second monitor) | "tab" | "window".
    pub window_mode: String,
    /// Per-screen overrides of `window_mode`, as a JSON object
    /// `{ "<surface>": "tab" | "window" }`. Defaults to `"{}"`.
    pub window_mode_overrides: String,
    /// When a second monitor is unplugged, dock the screens' windows back into
    /// the main window as tabs. "true" (default) | "false".
    pub window_dock_on_unplug: String,
    /// While Devdy is in the background, pending permission / question requests
    /// pop out into their own always-on-top windows. "true" (default) | "false"
    /// (= rely on the native notification only). With the main window in front
    /// they are always answered in-app. Read by the frontend only.
    pub permission_float_when_background: String,
    /// While the main window is split in two, the app sidebar shrinks to its
    /// icons. "true" (default) | "false". Read by the frontend only.
    pub split_compact_sidebar: String,
    /// Banner notifications are paused until this moment (Unix ms; "" = not
    /// paused). Set from the tray via `set_notifications_paused_until`, which
    /// also updates the in-memory copy the notifiers read
    /// (`notifications::notifications_paused`). Not portable.
    pub notifications_paused_until: String,
    /// Tahoe tone: "cool" | "neutral" (default) | "paper".
    pub tahoe_tone: String,
    /// Tahoe softness step: "-2" | "-1" | "0" (default) | "1" | "2".
    pub tahoe_softness: String,
    /// Increase contrast mode: "system" (default) | "on" | "off".
    pub increase_contrast: String,
    /// Time-of-day appearance schedule as JSON `ScheduleSlot[]`.
    pub appearance_schedule: String,
    /// Devdy Browser on for this machine (per-machine consent): `@playwright/mcp` servers are pointed at the shared browser. "false" (default) | "true".
    pub browser_enabled: String,
    /// The one-time Devdy Browser consent banner was dismissed on this machine.
    pub browser_consent_dismissed: String,
    /// Devdy Browser tab isolation between runs; "false" = pass-through (debug kill switch).
    pub browser_tab_isolation: String,
    /// Let agents bring Devdy Browser tabs/windows to front. "false" (default).
    pub browser_steal_focus: String,
    /// Close a run's tabs this many minutes after its last connection ended ("0" = never).
    pub browser_close_tabs_after_minutes: String,
    /// Close Devdy Browser after this many idle minutes ("0" = never).
    pub browser_idle_close_minutes: String,
    /// Pinned browser executable (set on first successful launch or by the user).
    pub browser_executable: String,
    /// Family of the pinned executable (chrome, edge, …); selects the profile dir.
    pub browser_family: String,
    /// Run Devdy Browser headless. "false" (default).
    pub browser_headless: String,
    /// Leave Devdy Browser running when Devdy quits (re-adopted next start).
    pub browser_keep_on_quit: String,
    /// Calendar: show reminders before Google Calendar events. "true" (default) | "false".
    pub calendar_reminder_enabled: String,
    /// Calendar: how many minutes before an event to show the reminder. Default "10".
    pub calendar_reminder_lead_min: String,
    /// Calendar: show lunar date overlay. "false" (default) | "true".
    pub calendar_lunar_enabled: String,
    /// Device sync / settings backup: carry the user's own SSH key files of VPS servers
    /// (sealed, into the other machine's Keychain). "true" (default) | "false". This machine only.
    pub device_sync_carry_ssh_keys: String,
}

/// `AppSettings` keys carried by a settings backup. Engine paths (`claude_path`, `codex_path`,
/// `node_path`) are removed settings — not present in `AppSettings`. Internal bookkeeping keys
/// (usage snapshots, balancer state, Inbox API token…) are never exported.
pub const PORTABLE_SETTING_KEYS: &[&str] = &[
    "default_engine",
    "claude_model",
    "codex_model",
    "extra_args",
    "theme",
    "language",
    "color_theme",
    "reduce_transparency",
    "ui_scale",
    "reading_text_size",
    "saved_prompts",
    "default_permission_mode",
    "terminal_app",
    "context_warn_percent",
    "context_limit_override",
    "budget_5h_percent",
    "budget_week_percent",
    "claude_auto_balance",
    "claude_auto_balance_min_swap_minutes",
    "claude_auto_balance_swap_threshold_pct",
    "codex_auto_balance",
    "codex_auto_balance_min_swap_minutes",
    "codex_auto_balance_swap_threshold_pct",
    "translate_engine",
    "translate_model",
    "translate_target_lang",
    "translate_style",
    "slackAutoTranslate",
    "discordAutoTranslate",
    "mcp_builtin_devdy_enabled",
    "mcp_builtin_google_enabled",
    "mcp_strict_config",
    "quit_background_policy",
    "window_mode",
    "window_mode_overrides",
    "window_dock_on_unplug",
    "permission_float_when_background",
    "split_compact_sidebar",
    // PR Inbox poller (pr_inbox).
    "pr_inbox.poll_minutes",
    "pr_inbox.review_prompt",
    "pr_inbox.review_prompt_id",
    "pr_inbox.rereview_prompt",
    "pr_inbox.rereview_prompt_id",
    // GitHub Mentions "Check with AI" prompt (github_mentions).
    "github_mentions.check_prompt",
    "github_mentions.check_prompt_id",
    // GitHub Mentions poller settings.
    "github_mentions.muted",
    "github_mentions.lookback_days",
    "github_mentions.poll_minutes",
    "github_mentions.ai_triage",
    "github_mentions.overrides.v1",
    // Delivery Radar board settings.
    "radar_settings",
    // Inbox API.
    "inbox_api_enabled",
    // Remote push notification kinds.
    "remote_push_events",
    // Google Calendar preferences.
    "calendar.reminder_enabled",
    "calendar.reminder_lead_min",
    "calendar.lunar_enabled",
    // Tahoe appearance (new in 0087).
    "tahoe_tone",
    "tahoe_softness",
    "increase_contrast",
    "appearance_schedule",
    // Focus (focus::settings).
    "focus.work_start",
    "focus.work_end",
    "focus.work_days",
    "focus.morning_time",
    "focus.notify_enabled",
    "focus.notify_kinds",
    // Devdy Browser (browser::).
    "browser_enabled",
    "browser_consent_dismissed",
    "browser_tab_isolation",
    "browser_steal_focus",
    "browser_close_tabs_after_minutes",
    "browser_idle_close_minutes",
    "browser_executable",
    "browser_family",
    "browser_headless",
    "browser_keep_on_quit",
];

/// Portable settings that still describe THIS machine (its terminal, windows,
/// screen, CLI flags, account balancing, notifications): a backup restore keeps
/// them, a device sync never carries them over.
pub const MACHINE_LOCAL_SETTING_KEYS: &[&str] = &[
    "terminal_app",
    "window_mode",
    "window_mode_overrides",
    "window_dock_on_unplug",
    "ui_scale",
    "extra_args",
    "quit_background_policy",
    "split_compact_sidebar",
    "claude_auto_balance",
    "claude_auto_balance_min_swap_minutes",
    "claude_auto_balance_swap_threshold_pct",
    "codex_auto_balance",
    "codex_auto_balance_min_swap_minutes",
    "codex_auto_balance_swap_threshold_pct",
    "focus.notify_enabled",
    "focus.notify_kinds",
    // Devdy Browser: consent, executable and process behavior are per machine.
    "browser_enabled",
    "browser_consent_dismissed",
    "browser_executable",
    "browser_family",
    "browser_headless",
    "browser_keep_on_quit",
];

/// Whether a device sync carries setting `key`.
pub fn is_sync_setting(key: &str) -> bool {
    PORTABLE_SETTING_KEYS.contains(&key) && !MACHINE_LOCAL_SETTING_KEYS.contains(&key)
}

/// Parse a `#rrggbb` hex string to RGB. Returns `None` on bad input.
fn parse_hex_color(hex: &str) -> Option<(u8, u8, u8)> {
    let h = hex.trim_start_matches('#');
    if h.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&h[0..2], 16).ok()?;
    let g = u8::from_str_radix(&h[2..4], 16).ok()?;
    let b = u8::from_str_radix(&h[4..6], 16).ok()?;
    Some((r, g, b))
}

/// Startup window background, using `tahoe_bg_dark` / `tahoe_bg_light` written
/// by the frontend after each appearance change, with Tahoe neutral fallbacks.
/// Used in `lib.rs` before the page loads; the boot script refines it after.
pub async fn startup_window_rgb(db: &Db, os_dark: bool) -> (u8, u8, u8) {
    let theme = stored_theme(db).await;
    let dark = match theme.as_str() {
        "dark" => true,
        "light" => false,
        _ => os_dark, // "system" / "schedule" both follow OS initially
    };
    let bg_key = if dark {
        "tahoe_bg_dark"
    } else {
        "tahoe_bg_light"
    };
    if let Some(hex) = sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?")
        .bind(bg_key)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
    {
        if let Some(rgb) = parse_hex_color(&hex) {
            return rgb;
        }
    }
    window_background_rgb(&theme, os_dark)
}

/// Native background of the main window before its page loads, from the
/// stored Light / Dark / System setting, so launch never paints white. The
/// webview's boot script (index.html) then paints the cached palette color.
/// Same neutrals as `FALLBACK_BG_*` in src/lib/themeCache.ts.
pub fn window_background_rgb(theme: &str, os_dark: bool) -> (u8, u8, u8) {
    let dark = match theme {
        "dark" => true,
        "light" => false,
        _ => os_dark,
    };
    if dark {
        (0x1c, 0x1d, 0x22)
    } else {
        (0xf4, 0xf3, 0xf0)
    }
}

/// Tahoe is the only desktop theme; any saved `color_theme` normalises to it.
pub fn normalize_color_theme(_value: &str) -> String {
    "tahoe".to_string()
}

/// Normalize a stored `tahoe_tone` value.
pub fn normalize_tahoe_tone(v: &str) -> String {
    match v {
        "cool" | "neutral" | "paper" => v.to_string(),
        _ => "neutral".to_string(),
    }
}

/// Normalize a stored `tahoe_softness` value ("-2"…"2").
pub fn normalize_tahoe_softness(v: &str) -> String {
    match v {
        "-2" | "-1" | "0" | "1" | "2" => v.to_string(),
        _ => "0".to_string(),
    }
}

/// Normalize a stored `increase_contrast` value.
pub fn normalize_contrast_pref(v: &str) -> String {
    match v {
        "on" | "off" => v.to_string(),
        _ => "system".to_string(),
    }
}

/// The stored `theme` setting ("system" when unset or unreadable).
pub async fn stored_theme(db: &Db) -> String {
    sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = 'theme'")
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| "system".to_string())
}

#[tauri::command]
pub async fn get_settings(db: State<'_, Db>) -> Result<AppSettings, String> {
    let rows = sqlx::query("SELECT key, value FROM settings")
        .fetch_all(db.inner())
        .await
        .map_err(|e| e.to_string())?;

    let mut settings = AppSettings {
        default_engine: "claude".to_string(),
        claude_model: "".to_string(),
        codex_model: "".to_string(),
        extra_args: "".to_string(),
        theme: "system".to_string(),
        language: "en".to_string(),
        color_theme: "tahoe".to_string(),
        reduce_transparency: "system".to_string(),
        ui_scale: "100".to_string(),
        reading_text_size: "15".to_string(),
        saved_prompts: "[]".to_string(),
        default_permission_mode: "default".to_string(),
        terminal_app: "terminal".to_string(),
        context_warn_percent: "80".to_string(),
        context_limit_override: "".to_string(),
        budget_5h_percent: "".to_string(),
        budget_week_percent: "".to_string(),
        claude_auto_balance: "true".to_string(),
        claude_auto_balance_min_swap_minutes: "10".to_string(),
        claude_auto_balance_swap_threshold_pct: "10".to_string(),
        codex_auto_balance: "true".to_string(),
        codex_auto_balance_min_swap_minutes: "10".to_string(),
        codex_auto_balance_swap_threshold_pct: "10".to_string(),
        translate_engine: "claude".to_string(),
        translate_model: "".to_string(),
        translate_target_lang: "vi".to_string(),
        translate_style: "natural".to_string(),
        slack_auto_translate: "true".to_string(),
        discord_auto_translate: "false".to_string(),
        mcp_builtin_devdy_enabled: "true".to_string(),
        mcp_builtin_google_enabled: "true".to_string(),
        mcp_strict_config: "false".to_string(),
        quit_background_policy: "ask".to_string(),
        window_mode: "auto".to_string(),
        window_mode_overrides: "{}".to_string(),
        window_dock_on_unplug: "true".to_string(),
        permission_float_when_background: "true".to_string(),
        split_compact_sidebar: "true".to_string(),
        notifications_paused_until: "".to_string(),
        tahoe_tone: "neutral".to_string(),
        tahoe_softness: "0".to_string(),
        increase_contrast: "system".to_string(),
        appearance_schedule: r#"[{"start":"07:00","mode":"light","tone":"cool","softness":-1},{"start":"12:00","mode":"light","tone":"neutral","softness":0},{"start":"17:00","mode":"light","tone":"paper","softness":1},{"start":"20:00","mode":"dark","tone":"paper","softness":1}]"#.to_string(),
        browser_enabled: "false".to_string(),
        browser_consent_dismissed: "false".to_string(),
        browser_tab_isolation: "true".to_string(),
        browser_steal_focus: "false".to_string(),
        browser_close_tabs_after_minutes: "1440".to_string(),
        browser_idle_close_minutes: "0".to_string(),
        browser_executable: "".to_string(),
        browser_family: "".to_string(),
        browser_headless: "false".to_string(),
        browser_keep_on_quit: "false".to_string(),
        calendar_reminder_enabled: "true".to_string(),
        calendar_reminder_lead_min: "10".to_string(),
        calendar_lunar_enabled: "false".to_string(),
        device_sync_carry_ssh_keys: "true".to_string(),
    };

    for row in rows {
        let key: String = row.get("key");
        let value: String = row.get("value");
        match key.as_str() {
            "default_engine" => settings.default_engine = value,
            "claude_model" => settings.claude_model = value,
            "codex_model" => settings.codex_model = value,
            "extra_args" => settings.extra_args = value,
            "theme" => settings.theme = value,
            "language" => settings.language = value,
            "color_theme" => settings.color_theme = normalize_color_theme(&value),
            "reduce_transparency" => settings.reduce_transparency = value,
            "ui_scale" => settings.ui_scale = value,
            "reading_text_size" => settings.reading_text_size = value,
            "saved_prompts" => settings.saved_prompts = value,
            "default_permission_mode" => settings.default_permission_mode = value,
            "terminal_app" => settings.terminal_app = value,
            "context_warn_percent" => settings.context_warn_percent = value,
            "context_limit_override" => settings.context_limit_override = value,
            "budget_5h_percent" => settings.budget_5h_percent = value,
            "budget_week_percent" => settings.budget_week_percent = value,
            "claude_auto_balance" => settings.claude_auto_balance = value,
            "claude_auto_balance_min_swap_minutes" => {
                settings.claude_auto_balance_min_swap_minutes = value
            }
            "claude_auto_balance_swap_threshold_pct" => {
                settings.claude_auto_balance_swap_threshold_pct = value
            }
            "codex_auto_balance" => settings.codex_auto_balance = value,
            "codex_auto_balance_min_swap_minutes" => {
                settings.codex_auto_balance_min_swap_minutes = value
            }
            "codex_auto_balance_swap_threshold_pct" => {
                settings.codex_auto_balance_swap_threshold_pct = value
            }
            "translate_engine" => settings.translate_engine = value,
            "translate_model" => settings.translate_model = value,
            "translate_target_lang" => settings.translate_target_lang = value,
            "translate_style" => settings.translate_style = value,
            "slackAutoTranslate" => settings.slack_auto_translate = value,
            "discordAutoTranslate" => settings.discord_auto_translate = value,
            "mcp_builtin_devdy_enabled" => settings.mcp_builtin_devdy_enabled = value,
            "mcp_builtin_google_enabled" => settings.mcp_builtin_google_enabled = value,
            "mcp_strict_config" => settings.mcp_strict_config = value,
            "quit_background_policy" => settings.quit_background_policy = value,
            "window_mode" => settings.window_mode = value,
            "window_mode_overrides" => settings.window_mode_overrides = value,
            "window_dock_on_unplug" => settings.window_dock_on_unplug = value,
            "permission_float_when_background" => settings.permission_float_when_background = value,
            "split_compact_sidebar" => settings.split_compact_sidebar = value,
            "notifications_paused_until" => settings.notifications_paused_until = value,
            "tahoe_tone" => settings.tahoe_tone = normalize_tahoe_tone(&value),
            "tahoe_softness" => settings.tahoe_softness = normalize_tahoe_softness(&value),
            "increase_contrast" => settings.increase_contrast = normalize_contrast_pref(&value),
            "appearance_schedule" => settings.appearance_schedule = value,
            "browser_enabled" => settings.browser_enabled = value,
            "browser_consent_dismissed" => settings.browser_consent_dismissed = value,
            "browser_tab_isolation" => settings.browser_tab_isolation = value,
            "browser_steal_focus" => settings.browser_steal_focus = value,
            "browser_close_tabs_after_minutes" => settings.browser_close_tabs_after_minutes = value,
            "browser_idle_close_minutes" => settings.browser_idle_close_minutes = value,
            "browser_executable" => settings.browser_executable = value,
            "browser_family" => settings.browser_family = value,
            "browser_headless" => settings.browser_headless = value,
            "browser_keep_on_quit" => settings.browser_keep_on_quit = value,
            "calendar.reminder_enabled" => settings.calendar_reminder_enabled = value,
            "calendar.reminder_lead_min" => settings.calendar_reminder_lead_min = value,
            "calendar.lunar_enabled" => settings.calendar_lunar_enabled = value,
            "device_sync.carry_ssh_keys" => settings.device_sync_carry_ssh_keys = value,
            _ => {}
        }
    }

    Ok(settings)
}

/// Resolve the global default engine, falling back to "claude" when unset or
/// empty. Used by run-creation paths now that engine is no longer stored
/// per-project.
pub async fn resolve_default_engine(db: &Db) -> String {
    sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = 'default_engine'")
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "claude".to_string())
}

/// The engine and model a one-shot AI call (GitHub mentions triage, Focus AI)
/// uses: the global default engine and that engine's default model setting
/// (`claude_model` / `codex_model`), as a new session gets them. An empty model
/// means the engine's own default.
pub async fn resolve_default_engine_model(db: &Db) -> (String, String) {
    let engine = resolve_default_engine(db).await;
    let key = if engine == "codex" {
        "codex_model"
    } else {
        "claude_model"
    };
    let model = sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?")
        .bind(key)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let model = model.trim().to_string();
    (engine, model)
}

const REMOVED_SETTING_KEYS: &[&str] = &["claude_path", "codex_path", "node_path"];

#[tauri::command]
pub async fn update_setting(
    app: tauri::AppHandle,
    db: State<'_, Db>,
    key: String,
    value: String,
) -> Result<(), String> {
    if REMOVED_SETTING_KEYS.contains(&key.as_str()) {
        return Err("setting_removed".to_string());
    }
    let _sync = crate::sync_freeze::shared().await?;
    set_setting(db.inner(), &key, &value).await?;
    // Devdy Browser: on/off and the isolation switch re-assemble MCP configs.
    crate::browser::on_setting_changed(&key, &value);
    crate::remote::live_lists::emit_setting_changed(&app, &key);
    Ok(())
}

pub async fn set_setting(db: &Db, key: &str, value: &str) -> Result<(), String> {
    sqlx::query("INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)")
        .bind(key)
        .bind(value)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        normalize_color_theme, normalize_contrast_pref, normalize_tahoe_softness,
        normalize_tahoe_tone, parse_hex_color, window_background_rgb,
    };

    #[test]
    fn browser_settings_sync_classification() {
        use super::{is_sync_setting, MACHINE_LOCAL_SETTING_KEYS, PORTABLE_SETTING_KEYS};
        for k in [
            "browser_enabled",
            "browser_consent_dismissed",
            "browser_executable",
            "browser_family",
            "browser_headless",
            "browser_keep_on_quit",
        ] {
            assert!(PORTABLE_SETTING_KEYS.contains(&k), "{k}");
            assert!(MACHINE_LOCAL_SETTING_KEYS.contains(&k), "{k}");
            assert!(!is_sync_setting(k), "{k}");
        }
        for k in [
            "browser_tab_isolation",
            "browser_steal_focus",
            "browser_close_tabs_after_minutes",
            "browser_idle_close_minutes",
        ] {
            assert!(is_sync_setting(k), "{k}");
        }
    }

    #[test]
    fn new_sync_settings_are_portable_and_synced() {
        use super::{is_sync_setting, PORTABLE_SETTING_KEYS};
        for k in [
            "github_mentions.muted",
            "github_mentions.lookback_days",
            "github_mentions.poll_minutes",
            "github_mentions.ai_triage",
            "github_mentions.overrides.v1",
            "radar_settings",
            "inbox_api_enabled",
            "remote_push_events",
            "calendar.reminder_enabled",
            "calendar.reminder_lead_min",
            "calendar.lunar_enabled",
        ] {
            assert!(PORTABLE_SETTING_KEYS.contains(&k), "not portable: {k}");
            assert!(is_sync_setting(k), "not sync: {k}");
        }
        // Server-driven keys must NOT be portable.
        assert!(!PORTABLE_SETTING_KEYS.contains(&"github_mentions.server_poll_interval_secs"));
    }

    #[test]
    fn all_color_themes_normalise_to_tahoe() {
        for id in [
            "tahoe",
            "default",
            "contrast",
            "warmnight",
            "macos",
            "nord",
            "",
            "x",
        ] {
            assert_eq!(normalize_color_theme(id), "tahoe");
        }
    }

    #[test]
    fn tahoe_tone_normalises() {
        for t in ["cool", "neutral", "paper"] {
            assert_eq!(normalize_tahoe_tone(t), t);
        }
        assert_eq!(normalize_tahoe_tone(""), "neutral");
        assert_eq!(normalize_tahoe_tone("warm"), "neutral");
    }

    #[test]
    fn tahoe_softness_normalises() {
        for s in ["-2", "-1", "0", "1", "2"] {
            assert_eq!(normalize_tahoe_softness(s), s);
        }
        assert_eq!(normalize_tahoe_softness(""), "0");
        assert_eq!(normalize_tahoe_softness("3"), "0");
    }

    #[test]
    fn contrast_pref_normalises() {
        assert_eq!(normalize_contrast_pref("on"), "on");
        assert_eq!(normalize_contrast_pref("off"), "off");
        assert_eq!(normalize_contrast_pref("system"), "system");
        assert_eq!(normalize_contrast_pref(""), "system");
    }

    #[test]
    fn hex_color_parsing() {
        assert_eq!(parse_hex_color("#1c1d21"), Some((0x1c, 0x1d, 0x21)));
        assert_eq!(parse_hex_color("#f7f7f5"), Some((0xf7, 0xf7, 0xf5)));
        assert_eq!(parse_hex_color("1c1d21"), Some((0x1c, 0x1d, 0x21)));
        assert_eq!(parse_hex_color("#gg0000"), None);
        assert_eq!(parse_hex_color("#abc"), None);
        assert_eq!(parse_hex_color(""), None);
    }

    #[test]
    fn window_background_follows_explicit_theme_then_os() {
        let dark = (0x1c, 0x1d, 0x22);
        let light = (0xf4, 0xf3, 0xf0);
        assert_eq!(window_background_rgb("dark", false), dark);
        assert_eq!(window_background_rgb("light", true), light);
        assert_eq!(window_background_rgb("system", true), dark);
        assert_eq!(window_background_rgb("", false), light);
    }
}
