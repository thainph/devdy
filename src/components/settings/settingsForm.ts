// The Settings screen's app-settings form, shared by SettingsView (which creates
// and provides it) and its section tabs (`*Tab.vue`, which inject it): the
// settings table loaded once, auto-saved (debounced) on change, with the
// appearance / language / UI-scale side effects applied instantly.
import { computed, inject, onUnmounted, ref, watch, type InjectionKey } from 'vue'
import type { UnlistenFn } from '@tauri-apps/api/event'
import { useI18n } from 'vue-i18n'
import { invoke } from '@/lib/tauri'
import { setLocale } from '@/i18n'
import { useToast } from '@/composables/useToast'
import { useAppSettingsStore } from '@/stores/appSettings'
import { useModelCatalogStore } from '@/stores/modelCatalog'
import { applyReduceTransparency, applyTheme, applyTahoeSettings } from '@/lib/appTheme'
import { broadcastScaleSettings, listenScaleSettings } from '@/lib/uiScaleRuntime'
import { MODEL_OPTIONS, withCurrentModel } from '@/lib/engineOptions'

export interface AppSettings {
  default_engine: string
  claude_path: string
  codex_path: string
  claude_model: string
  codex_model: string
  extra_args: string
  theme: string
  language: string
  color_theme: string
  reduce_transparency: string
  ui_scale: string
  reading_text_size: string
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
  codex_auto_balance: string
  codex_auto_balance_min_swap_minutes: string
  codex_auto_balance_swap_threshold_pct: string
  translate_engine: string
  translate_model: string
  translate_target_lang: string
  translate_style: string
  mcp_strict_config: string
  quit_background_policy: string
  // Tahoe appearance — integrator must add these to AppSettings store + Rust
  tahoe_tone: string
  tahoe_softness: string
  increase_contrast: string
  appearance_schedule: string
}

/** Creates the form; call once, from SettingsView's setup, and `provide` it. */
export function createSettingsForm() {
  const { t } = useI18n()
  const { toast } = useToast()
  const appSettings = useAppSettingsStore()
  const modelCatalog = useModelCatalogStore()
  let unlistenScale: UnlistenFn | null = null

  const settings = ref<AppSettings>({
    default_engine: 'claude',
    claude_path: 'claude',
    codex_path: 'codex',
    claude_model: '',
    codex_model: '',
    extra_args: '',
    theme: 'system',
    language: 'en',
    color_theme: 'default',
    reduce_transparency: 'system',
    ui_scale: '100',
    reading_text_size: '15',
    saved_prompts: '[]',
    default_permission_mode: 'default',
    terminal_app: 'terminal',
    context_warn_percent: '80',
    context_limit_override: '',
    budget_5h_percent: '',
    budget_week_percent: '',
    claude_auto_balance: 'true',
    claude_auto_balance_min_swap_minutes: '10',
    claude_auto_balance_swap_threshold_pct: '10',
    codex_auto_balance: 'true',
    codex_auto_balance_min_swap_minutes: '10',
    codex_auto_balance_swap_threshold_pct: '10',
    translate_engine: 'claude',
    translate_model: '',
    translate_target_lang: 'vi',
    translate_style: 'natural',
    mcp_strict_config: 'false',
    quit_background_policy: 'ask',
    tahoe_tone: 'neutral',
    tahoe_softness: '0',
    increase_contrast: 'system',
    appearance_schedule: '[]',
  })

  // Claude model choices = the pinned table, annotated with the last validation
  // sweep, plus whatever is already saved (so an id dropped from the table — or a
  // family alias from an older build — is never silently rewritten).
  const claudeModelOptions = computed(() =>
    modelCatalog.withValidation(
      withCurrentModel(CLAUDE_MODEL_OPTIONS, settings.value.claude_model),
    ),
  )
  // Codex model choices = curated fallback, replaced by the CLI-refreshed cache
  // (`codex debug models`) once the user refreshes in Settings.
  const codexModelOptions = computed(() => modelCatalog.codexOptions(CODEX_MODEL_OPTIONS))

  // Translation model choices follow the chosen translation engine, reusing the
  // same option tables (with cached models merged in) as the selectors.
  const translateModelOptions = computed(() =>
    settings.value.translate_engine === 'codex' ? codexModelOptions.value : claudeModelOptions.value,
  )

  // Reset the translation model when switching to an engine that doesn't offer it.
  watch(
    () => settings.value.translate_engine,
    () => {
      if (!translateModelOptions.value.some((o) => o.value === settings.value.translate_model)) {
        settings.value.translate_model = ''
      }
    },
  )

  // The pinned Claude table, shared with the composer and the remote controller.
  // Only the leading "Default" placeholder is translated; the rest are model ids.
  const CLAUDE_MODEL_OPTIONS = MODEL_OPTIONS.claude.map((o) =>
    o.value === '' ? { ...o, label: t('settings.ai.modelDefault') } : o,
  )
  const CODEX_MODEL_OPTIONS = [
    { value: '', label: t('settings.ai.modelDefault') },
    { value: 'gpt-5.5', label: 'gpt-5.5' },
    { value: 'gpt-5.4', label: 'gpt-5.4' },
    { value: 'gpt-5.3-codex', label: 'gpt-5.3-codex' },
    { value: 'gpt-5.2-codex', label: 'gpt-5.2-codex' },
    { value: 'gpt-5.1-codex-mini', label: 'gpt-5.1-codex-mini' },
  ]
  const loading = ref(true)
  // Snapshot of the last persisted settings so the auto-save watcher only
  // pushes keys that actually changed.
  let lastSaved: AppSettings | null = null
  let saveTimer: ReturnType<typeof setTimeout> | null = null

  /** Reads the settings table; the first step of SettingsView's load. */
  async function load() {
    settings.value = await invoke<AppSettings>('get_settings')
    // Older backends don't know this key yet; show the default instead of a blank select.
    settings.value.quit_background_policy ||= 'ask'
    lastSaved = { ...settings.value }
    lastScaleKey = scaleKey()
    // ⌘= / ⌘− / ⌘0 persist the scale from the main window; mirror it here so the
    // select shows it and the auto-save doesn't write the old value back.
    unlistenScale = await listenScaleSettings((v) => {
      if (v.ui_scale === settings.value.ui_scale && v.reading_text_size === settings.value.reading_text_size) return
      settings.value.ui_scale = v.ui_scale
      settings.value.reading_text_size = v.reading_text_size
      lastScaleKey = scaleKey()
      if (lastSaved) Object.assign(lastSaved, v)
    })
  }

  onUnmounted(() => {
    if (unlistenScale) unlistenScale()
  })

  // UI scale / reading size apply to every window at once (not after the debounced
  // save): each window's App.vue follows the broadcast. `lastScaleKey` stops an
  // echo from a change that came in on that broadcast.
  let lastScaleKey = ''
  function scaleKey() {
    return `${settings.value.ui_scale}|${settings.value.reading_text_size}`
  }
  watch(scaleKey, (key) => {
    if (loading.value || key === lastScaleKey) return
    lastScaleKey = key
    void broadcastScaleSettings({ ui_scale: settings.value.ui_scale, reading_text_size: settings.value.reading_text_size })
  })

  async function persistChanges() {
    if (!lastSaved) return
    const changed = Object.entries(settings.value).filter(
      ([k, v]) => String(v) !== String(lastSaved![k as keyof AppSettings]),
    )
    if (!changed.length) return
    try {
      for (const [key, value] of changed) {
        await invoke('update_setting', { key, value: String(value) })
      }
      lastSaved = { ...settings.value }
      // Keep the shared settings store (context meter + budget badge) in sync.
      appSettings.refresh().catch(() => {})
      toast.success(t('settings.toast.saved'))
    } catch (e) {
      toast.error(String(e))
    }
  }

  // Auto-save: persist (debounced) whenever a setting changes.
  watch(settings, () => {
    if (loading.value || !lastSaved) return
    if (saveTimer) clearTimeout(saveTimer)
    saveTimer = setTimeout(persistChanges, 400)
  }, { deep: true })

  // Apply theme instantly (don't wait for the debounced save).
  watch(() => settings.value.theme, (v) => {
    if (!loading.value) applyTheme(v)
  })
  watch(() => settings.value.reduce_transparency, (v) => {
    if (!loading.value) applyReduceTransparency(v)
  })
  // Apply Tahoe tone/softness/contrast/schedule instantly.
  watch(() => settings.value.tahoe_tone, (v) => {
    if (!loading.value) applyTahoeSettings({ tone: v })
  })
  watch(() => settings.value.tahoe_softness, (v) => {
    if (!loading.value) applyTahoeSettings({ softness: v })
  })
  watch(() => settings.value.increase_contrast, (v) => {
    if (!loading.value) applyTahoeSettings({ contrast: v })
  })
  watch(() => settings.value.appearance_schedule, (v) => {
    if (!loading.value) applyTahoeSettings({ schedule: v })
  })
  // Apply language instantly (don't wait for the debounced save).
  watch(() => settings.value.language, (v) => {
    if (!loading.value) setLocale(v)
  })

  return {
    settings,
    loading,
    claudeModelOptions,
    codexModelOptions,
    translateModelOptions,
    load,
    persistChanges,
  }
}

export type SettingsForm = ReturnType<typeof createSettingsForm>

export const SETTINGS_FORM_KEY: InjectionKey<SettingsForm> = Symbol('settingsForm')

/** The form SettingsView provides; for its section tabs. */
export function useSettingsForm(): SettingsForm {
  const form = inject(SETTINGS_FORM_KEY)
  if (!form) throw new Error('useSettingsForm() outside SettingsView')
  return form
}
