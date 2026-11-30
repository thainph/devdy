use crate::db::Db;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use tauri::State;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct AppSettings {
    pub default_engine: String,
    pub claude_path: String,
    pub codex_path: String,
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
    /// Enable the animated decorative background for scenic themes (e.g. the
    /// Full Moon night scene). "true" (default) | "false".
    pub animated_background: String,
    /// Opaque surfaces, no backdrop blur: "system" (default, follows the OS
    /// Reduce transparency / Increase contrast) | "on" | "off".
    pub reduce_transparency: String,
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
    /// Engine used by the "translate selection" feature ("claude" | "codex").
    pub translate_engine: String,
    /// Model used for translations ("" = a fast default, e.g. haiku for Claude).
    pub translate_model: String,
    /// Default target language for translations (code or name, e.g. "vi").
    pub translate_target_lang: String,
    /// Translation style: "natural" | "literal" | "technical" | "formal" | "casual".
    pub translate_style: String,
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
    /// Show the floating DY Cyber Fox mascot. "true" | "false" (default).
    pub cyber_fox_enabled: String,
    /// Floating mascot size: "sm" | "md" (default) | "lg".
    pub cyber_fox_size: String,
    /// Where the mascot floats: "in-app" (default, inside the app window) |
    /// "desktop" (a frameless always-on-top pet window over the desktop).
    pub cyber_fox_mode: String,
    /// Play a short Cyber Fox "voice" sound when a speech bubble appears.
    /// "true" (default) | "false".
    pub cyber_fox_sound: String,
    /// Let the mascot use a one-shot AI call to write important speech bubbles.
    /// "true" | "false" (default).
    pub mascot_speech_enabled: String,
    /// Engine used by mascot AI speech ("" = follow default_engine).
    pub mascot_speech_engine: String,
    /// Model used by mascot AI speech ("" = fast default, e.g. haiku for Claude).
    pub mascot_speech_model: String,
    /// Lite / performance mode for the mascot: trims the heaviest effects
    /// (glow tails, orbit blur/blend, ground-dot density) for weaker machines.
    /// "false" (default, full effects) | "true".
    pub cyber_fox_lite: String,
    /// Preferred Vietnamese TTS voice NAME for the mascot (as reported by the
    /// browser Web Speech API). "" (default) = auto-pick the first vi voice.
    pub cyber_fox_voice_vi: String,
    /// Preferred English TTS voice NAME for the mascot. "" (default) = auto-pick
    /// the first en voice.
    pub cyber_fox_voice_en: String,
    /// Mascot TTS speaking rate. "1" (default); range ~0.5–2.0.
    pub cyber_fox_voice_rate: String,
    /// Mascot TTS voice pitch. "1.15" (default); range ~0–2.0.
    pub cyber_fox_voice_pitch: String,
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
}

/// `AppSettings` keys carried by a settings backup. `claude_path` / `codex_path` are left out:
/// they are machine-specific binary paths. Internal bookkeeping keys (usage snapshots, balancer
/// state, Inbox API token…) are never exported.
pub const PORTABLE_SETTING_KEYS: &[&str] = &[
    "default_engine",
    "claude_model",
    "codex_model",
    "extra_args",
    "theme",
    "language",
    "color_theme",
    "animated_background",
    "reduce_transparency",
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
    "translate_engine",
    "translate_model",
    "translate_target_lang",
    "translate_style",
    "mcp_builtin_devdy_enabled",
    "mcp_builtin_google_enabled",
    "mcp_strict_config",
    "cyber_fox_enabled",
    "cyber_fox_size",
    "cyber_fox_mode",
    "cyber_fox_sound",
    "mascot_speech_enabled",
    "mascot_speech_engine",
    "mascot_speech_model",
    "cyber_fox_lite",
    "cyber_fox_voice_vi",
    "cyber_fox_voice_en",
    "cyber_fox_voice_rate",
    "cyber_fox_voice_pitch",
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
    // Focus (focus::settings); the calendar choice stays per machine.
    "focus.work_start",
    "focus.work_end",
    "focus.work_days",
    "focus.morning_time",
    "focus.notify_enabled",
    "focus.notify_kinds",
    "focus.calibration_enabled",
    "focus.ai_engine",
    "focus.ai_model",
];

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
        (0x0a, 0x0c, 0x19)
    } else {
        (0xf8, 0xf8, 0xfc)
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
        claude_path: "claude".to_string(),
        codex_path: "codex".to_string(),
        claude_model: "".to_string(),
        codex_model: "".to_string(),
        extra_args: "".to_string(),
        theme: "system".to_string(),
        language: "en".to_string(),
        color_theme: "default".to_string(),
        animated_background: "true".to_string(),
        reduce_transparency: "system".to_string(),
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
        translate_engine: "claude".to_string(),
        translate_model: "".to_string(),
        translate_target_lang: "vi".to_string(),
        translate_style: "natural".to_string(),
        mcp_builtin_devdy_enabled: "true".to_string(),
        mcp_builtin_google_enabled: "true".to_string(),
        mcp_strict_config: "false".to_string(),
        cyber_fox_enabled: "false".to_string(),
        cyber_fox_size: "md".to_string(),
        cyber_fox_mode: "in-app".to_string(),
        cyber_fox_sound: "true".to_string(),
        mascot_speech_enabled: "false".to_string(),
        mascot_speech_engine: "".to_string(),
        mascot_speech_model: "".to_string(),
        cyber_fox_lite: "false".to_string(),
        cyber_fox_voice_vi: "".to_string(),
        cyber_fox_voice_en: "".to_string(),
        cyber_fox_voice_rate: "1".to_string(),
        cyber_fox_voice_pitch: "1.15".to_string(),
        quit_background_policy: "ask".to_string(),
        window_mode: "auto".to_string(),
        window_mode_overrides: "{}".to_string(),
        window_dock_on_unplug: "true".to_string(),
        permission_float_when_background: "true".to_string(),
        split_compact_sidebar: "true".to_string(),
        notifications_paused_until: "".to_string(),
    };

    for row in rows {
        let key: String = row.get("key");
        let value: String = row.get("value");
        match key.as_str() {
            "default_engine" => settings.default_engine = value,
            "claude_path" => settings.claude_path = value,
            "codex_path" => settings.codex_path = value,
            "claude_model" => settings.claude_model = value,
            "codex_model" => settings.codex_model = value,
            "extra_args" => settings.extra_args = value,
            "theme" => settings.theme = value,
            "language" => settings.language = value,
            "color_theme" => settings.color_theme = value,
            "animated_background" => settings.animated_background = value,
            "reduce_transparency" => settings.reduce_transparency = value,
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
            "translate_engine" => settings.translate_engine = value,
            "translate_model" => settings.translate_model = value,
            "translate_target_lang" => settings.translate_target_lang = value,
            "translate_style" => settings.translate_style = value,
            "mcp_builtin_devdy_enabled" => settings.mcp_builtin_devdy_enabled = value,
            "mcp_builtin_google_enabled" => settings.mcp_builtin_google_enabled = value,
            "mcp_strict_config" => settings.mcp_strict_config = value,
            "cyber_fox_enabled" => settings.cyber_fox_enabled = value,
            "cyber_fox_size" => settings.cyber_fox_size = value,
            "cyber_fox_mode" => settings.cyber_fox_mode = value,
            "cyber_fox_sound" => settings.cyber_fox_sound = value,
            "mascot_speech_enabled" => settings.mascot_speech_enabled = value,
            "mascot_speech_engine" => settings.mascot_speech_engine = value,
            "mascot_speech_model" => settings.mascot_speech_model = value,
            "cyber_fox_lite" => settings.cyber_fox_lite = value,
            "cyber_fox_voice_vi" => settings.cyber_fox_voice_vi = value,
            "cyber_fox_voice_en" => settings.cyber_fox_voice_en = value,
            "cyber_fox_voice_rate" => settings.cyber_fox_voice_rate = value,
            "cyber_fox_voice_pitch" => settings.cyber_fox_voice_pitch = value,
            "quit_background_policy" => settings.quit_background_policy = value,
            "window_mode" => settings.window_mode = value,
            "window_mode_overrides" => settings.window_mode_overrides = value,
            "window_dock_on_unplug" => settings.window_dock_on_unplug = value,
            "permission_float_when_background" => {
                settings.permission_float_when_background = value
            }
            "split_compact_sidebar" => settings.split_compact_sidebar = value,
            "notifications_paused_until" => settings.notifications_paused_until = value,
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

#[tauri::command]
pub async fn update_setting(
    db: State<'_, Db>,
    key: String,
    value: String,
) -> Result<(), String> {
    set_setting(db.inner(), &key, &value).await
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
    use super::window_background_rgb;

    #[test]
    fn window_background_follows_explicit_theme_then_os() {
        let dark = (0x0a, 0x0c, 0x19);
        let light = (0xf8, 0xf8, 0xfc);
        assert_eq!(window_background_rgb("dark", false), dark);
        assert_eq!(window_background_rgb("light", true), light);
        assert_eq!(window_background_rgb("system", true), dark);
        assert_eq!(window_background_rgb("", false), light);
    }
}
