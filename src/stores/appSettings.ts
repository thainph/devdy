import { defineStore } from 'pinia'
import { ref } from 'vue'
import { invoke } from '@/lib/tauri'
import type { BrowserSettings } from '@/lib/devdyBrowser'

/**
 * Reactive mirror of the backend `AppSettings`, loaded once and shared across
 * components that need settings outside of the Settings screen (the context
 * meter and the token-budget badge). SettingsView still owns editing; it calls
 * `refresh()` after persisting so this store stays in sync.
 */
export interface AppSettings extends BrowserSettings {
  default_engine: string
  claude_model: string
  codex_model: string
  extra_args: string
  theme: string
  language: string
  color_theme: string
  reduce_transparency: string
  /** Webview zoom of every window, in percent (see lib/uiScale). */
  ui_scale: string
  /** Body size of agent output / markdown / Slack messages, in px. */
  reading_text_size: string
  /** Reusable prompt library as a JSON array string; parse with `parseSavedPrompts`. */
  saved_prompts: string
  default_permission_mode: string
  terminal_app: string
  context_warn_percent: string
  context_limit_override: string
  budget_5h_percent: string
  budget_week_percent: string
  claude_auto_balance: string
  claude_auto_balance_min_swap_minutes: string
  claude_auto_balance_swap_threshold_pct: string
  translate_engine: string
  translate_model: string
  translate_target_lang: string
  translate_style: string
  mcp_builtin_devdy_enabled: string
  mcp_builtin_google_enabled: string
  /** "true" = Claude runs load only Devdy-injected MCP servers (strictMcpConfig). */
  mcp_strict_config: string
  /** What quitting does with running sessions / leftover processes: 'ask' | 'stop_all' | 'keep_leftovers'. */
  quit_background_policy: string
  /** Where surfaces (PR Inbox, Calendar, Slack, Todos…) open: 'auto' | 'tab' | 'window'. */
  window_mode: string
  /** JSON object of per-surface overrides: `{ "<surface>": "tab" | "window" }`. */
  window_mode_overrides: string
  /** "true" = dock windows from an unplugged monitor back as tabs. */
  window_dock_on_unplug: string
  /**
   * "true" (default) | "false": while Devdy is in the background, pending permission
   * requests open their standalone windows; "false" = native notification only.
   * In front, the main window always answers them in-app.
   */
  permission_float_when_background: string
  /** "true" (default) | "false": while the main window is split, the sidebar shows icons only. */
  split_compact_sidebar: string
  /** Banner notifications are paused until this Unix-ms moment ("" = not paused). Set from the tray. */
  notifications_paused_until: string
  /** Tahoe tone: 'cool' | 'neutral' | 'paper'. */
  tahoe_tone: string
  /** Tahoe softness step: '-2' | '-1' | '0' | '1' | '2'. */
  tahoe_softness: string
  /** Increase contrast mode: 'system' | 'on' | 'off'. */
  increase_contrast: string
  /** Time-of-day appearance schedule as JSON ScheduleSlot[]. */
  appearance_schedule: string
  /** "true" (default) | "false": device sync / backup export carry VPS servers' own ~/.ssh key files. Machine-local. */
  device_sync_carry_ssh_keys?: string
}

export const useAppSettingsStore = defineStore('appSettings', () => {
  const settings = ref<AppSettings | null>(null)
  const loaded = ref(false)

  async function refresh() {
    settings.value = await invoke<AppSettings>('get_settings')
    loaded.value = true
  }

  /** Load once; subsequent calls are no-ops (use refresh() to force-reload). */
  async function ensureLoaded() {
    if (!loaded.value) await refresh()
  }

  return { settings, loaded, refresh, ensureLoaded }
})
