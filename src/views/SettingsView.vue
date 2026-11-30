<script setup lang="ts">
import { ref, onMounted, onUnmounted, computed, watch } from 'vue'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { openUrl } from '@tauri-apps/plugin-opener'
import { invoke } from '@/lib/tauri'
import {
  Cpu, Palette, FileText, ShieldAlert, Sparkles, Github, Gitlab, Cloud, CloudCog,
  CheckCircle2, AlertTriangle, Trash2, Plus, Pencil, Gauge, Radio,
  RefreshCw, Loader2, BadgeCheck, HardDrive, Bot, RotateCcw, UserCircle,
  LogIn, Star, ChevronDown, ArrowRightLeft, Inbox, GripVertical, Target, ArchiveRestore, UserCheck,
} from 'lucide-vue-next'
import { useI18n } from 'vue-i18n'
import { useRoute } from 'vue-router'
import { setLocale, SUPPORTED_LOCALES } from '@/i18n'
import { Banner, Button, Input, Textarea, Card, AppSelect, PageHeader, ToggleSwitch } from '@/components/ui'
import WindowTabsSettings from '@/components/surfaces/WindowTabsSettings.vue'
import CyberFox from '@/components/CyberFoxCanvas.vue'
import MascotStars from '@/components/MascotStars.vue'
import MascotBubble from '@/components/MascotBubble.vue'
import DevicesSettings from '@/components/DevicesSettings.vue'
import SettingsBackup from '@/components/SettingsBackup.vue'
import InboxApiSettings from '@/components/InboxApiSettings.vue'
import SlackCustomersSettings from '@/components/SlackCustomersSettings.vue'
import FocusSettings from '@/components/FocusSettings.vue'
import GithubAccountBoards from '@/components/GithubAccountBoards.vue'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'
import { useDragSort } from '@/composables/useDragSort'
import { useGithubAccountsStore, type PatValidation } from '@/stores/githubAccounts'
import { useGithubBoardsStore } from '@/stores/githubBoards'
import { useProjectsStore } from '@/stores/projects'
import { useGitlabAccountsStore, type GitlabPatValidation } from '@/stores/gitlabAccounts'
import { useAwsAccountsStore, isSsoLoginRequired, type AwsAccountPayload, type AwsProfileInfo, type AwsValidation } from '@/stores/awsAccounts'
import AwsProfilePicker from '@/components/AwsProfilePicker.vue'
import AzureAccountsSettings from '@/components/AzureAccountsSettings.vue'
import ColorThemePicker from '@/components/ColorThemePicker.vue'
import { applySystemAccent } from '@/lib/systemAccent'
import { applyTheme } from '@/lib/appTheme'
import { APPEARANCE_DEFAULTS, READING_SIZES, UI_SCALE_STEPS } from '@/lib/uiScale'
import { broadcastScaleSettings, listenScaleSettings } from '@/lib/uiScaleRuntime'
import { useAzureAccountsStore } from '@/stores/azureAccounts'
import { useClaudeAccountsStore, type ClaudeValidation } from '@/stores/claudeAccounts'
import { useAppSettingsStore } from '@/stores/appSettings'
import { useMascotLevelStore } from '@/stores/mascotLevel'
import { type MascotBubbleVariant, type MascotBubbleMessage } from '@/composables/useMascotBubble'
import { pickMascotVoice } from '@/composables/mascotVoiceLines'
import { useMascotSpeech, useVoiceList, speechSupported } from '@/composables/useMascotSpeech'
import { useMascotSpeaking } from '@/composables/useMascotSpeaking'
import { useBudgetStore } from '@/stores/budget'
import { useModelCatalogStore } from '@/stores/modelCatalog'
import { MODEL_OPTIONS, withCurrentModel } from '@/lib/engineOptions'
import {
  type SavedPrompt, newPromptId, parseSavedPrompts, serializeSavedPrompts, promptLabel,
} from '@/lib/savedPrompts'

const { t, locale } = useI18n()
const appSettings = useAppSettingsStore()
const budget = useBudgetStore()
const modelCatalog = useModelCatalogStore()
const { confirm } = useConfirm()
const { toast } = useToast()

// The detailed subscription plan-usage breakdown now lives in the Stats view.
// Settings keeps the `plan_usage_updated` listener only to keep the budget badge
// (which derives from the same /usage data) in sync.
let unlistenPlanUsage: UnlistenFn | null = null
let unlistenBudgetStatus: UnlistenFn | null = null
let unlistenDefaultChanged: UnlistenFn | null = null
let unlistenScale: UnlistenFn | null = null

interface AppSettings {
  default_engine: string
  claude_path: string
  codex_path: string
  claude_model: string
  codex_model: string
  extra_args: string
  theme: string
  language: string
  color_theme: string
  animated_background: string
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
  translate_engine: string
  translate_model: string
  translate_target_lang: string
  translate_style: string
  mcp_strict_config: string
  cyber_fox_enabled: string
  cyber_fox_size: string
  cyber_fox_mode: string
  cyber_fox_sound: string
  mascot_speech_enabled: string
  mascot_speech_engine: string
  mascot_speech_model: string
  cyber_fox_lite: string
  cyber_fox_voice_vi: string
  cyber_fox_voice_en: string
  cyber_fox_voice_rate: string
  cyber_fox_voice_pitch: string
  quit_background_policy: string
}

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
  animated_background: 'true',
  ui_scale: '100',
  reading_text_size: '14',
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
  translate_engine: 'claude',
  translate_model: '',
  translate_target_lang: 'vi',
  translate_style: 'natural',
  mcp_strict_config: 'false',
  cyber_fox_enabled: 'false',
  cyber_fox_size: 'md',
  cyber_fox_mode: 'in-app',
  cyber_fox_sound: 'true',
  mascot_speech_enabled: 'false',
  mascot_speech_engine: '',
  mascot_speech_model: '',
  cyber_fox_lite: 'auto',
  cyber_fox_voice_vi: '',
  cyber_fox_voice_en: '',
  cyber_fox_voice_rate: '1',
  cyber_fox_voice_pitch: '1.15',
  quit_background_policy: 'ask',
})

type CyberFoxPreviewState =
  | 'idle'
  | 'thinking'
  | 'loading'
  | 'success'
  | 'error'
  | 'permission'

// Only the states the live mascot actually reaches (see CyberFoxFloating).
const CYBER_FOX_STATES: { id: CyberFoxPreviewState; labelKey: string }[] = [
  { id: 'idle', labelKey: 'settings.mascot.states.idle' },
  { id: 'thinking', labelKey: 'settings.mascot.states.thinking' },
  { id: 'loading', labelKey: 'settings.mascot.states.loading' },
  { id: 'success', labelKey: 'settings.mascot.states.success' },
  { id: 'error', labelKey: 'settings.mascot.states.error' },
  { id: 'permission', labelKey: 'settings.mascot.states.permission' },
]
const cyberFoxPreviewState = ref<CyberFoxPreviewState>('idle')
// Breakthrough VFX demo trigger for the preview (bump = replay the pillar) +
// a matching speech bubble so the preview mirrors a real level-up.
const previewLevelUpAt = ref(0)
function demoLevelUp() {
  previewLevelUpAt.value = Date.now()
  const text = t('mascot.bubble.levelUp', {
    realm: t(selectedPetRealm.value.labelKey),
    tier: selectedPetTier.value,
  })
  previewBubble.value = {
    id: ++previewBubbleSeq,
    text,
    variant: 'success',
    duration: 4000,
  }
  beginSpeaking(1600)
  if (settings.value.cyber_fox_sound === 'true' && speechSupported()) {
    speakMascot(text, String(locale.value), {
      voiceName:
        locale.value === 'vi'
          ? settings.value.cyber_fox_voice_vi
          : settings.value.cyber_fox_voice_en,
      rate: parseFloat(settings.value.cyber_fox_voice_rate) || 1,
      pitch: parseFloat(settings.value.cyber_fox_voice_pitch) || 1.15,
    })
  }
}

const PET_REALMS = [
  {
    id: 'luyen_khi',
    labelKey: 'settings.mascot.levels.realms.luyenKhi',
    accentClass: 'border-sky-500/50 bg-sky-500/10 text-sky-700 dark:text-sky-200',
    barClass: 'bg-sky-500',
  },
  {
    id: 'truc_co',
    labelKey: 'settings.mascot.levels.realms.trucCo',
    accentClass: 'border-emerald-500/50 bg-emerald-500/10 text-emerald-700 dark:text-emerald-200',
    barClass: 'bg-emerald-500',
  },
  {
    id: 'kim_dan',
    labelKey: 'settings.mascot.levels.realms.kimDan',
    accentClass: 'border-amber-500/50 bg-amber-500/10 text-amber-700 dark:text-amber-200',
    barClass: 'bg-amber-500',
  },
  {
    id: 'nguyen_anh',
    labelKey: 'settings.mascot.levels.realms.nguyenAnh',
    accentClass: 'border-violet-500/50 bg-violet-500/10 text-violet-700 dark:text-violet-200',
    barClass: 'bg-violet-500',
  },
  {
    id: 'hoa_than',
    labelKey: 'settings.mascot.levels.realms.hoaThan',
    accentClass: 'border-rose-500/50 bg-rose-500/10 text-rose-700 dark:text-rose-200',
    barClass: 'bg-rose-500',
  },
  {
    id: 'anh_bien',
    labelKey: 'settings.mascot.levels.realms.anhBien',
    accentClass: 'border-cyan-500/50 bg-cyan-500/10 text-cyan-700 dark:text-cyan-200',
    barClass: 'bg-cyan-500',
  },
  {
    id: 'van_dinh',
    labelKey: 'settings.mascot.levels.realms.vanDinh',
    accentClass: 'border-fuchsia-500/50 bg-fuchsia-500/10 text-fuchsia-700 dark:text-fuchsia-200',
    barClass: 'bg-fuchsia-500',
  },
] as const
type PetRealm = (typeof PET_REALMS)[number]
type PetRealmId = PetRealm['id']
const PET_TIERS = [1, 2, 3, 4, 5] as const
type PetTier = (typeof PET_TIERS)[number]
const PET_TIER_COUNT = PET_TIERS.length
const selectedPetRealmId = ref<PetRealmId>('luyen_khi')
const selectedPetTier = ref<PetTier>(1)
const selectedPetRealm = computed<PetRealm>(() =>
  PET_REALMS.find((realm) => realm.id === selectedPetRealmId.value) ?? PET_REALMS[0],
)
const selectedPetRealmIndex = computed(() =>
  Math.max(0, PET_REALMS.findIndex((realm) => realm.id === selectedPetRealmId.value)),
)
const selectedPetLevel = computed(() =>
  selectedPetRealmIndex.value * PET_TIER_COUNT + selectedPetTier.value,
)
const selectedPetProgress = computed(() =>
  Math.round((selectedPetTier.value / PET_TIER_COUNT) * 100),
)

function selectPetRealm(realm: PetRealm) {
  selectedPetRealmId.value = realm.id
}

function selectPetTier(tier: PetTier) {
  selectedPetTier.value = tier
}

function petRealmRange(index: number) {
  const from = index * PET_TIER_COUNT + 1
  const to = from + PET_TIER_COUNT - 1
  return t('settings.mascot.levels.levelRange', { from, to })
}

// Earned mascot level — auto-derived from cumulative token usage (read-only).
const mascotLevelStore = useMascotLevelStore()
mascotLevelStore.ensureLoaded()
const earned = computed(() => mascotLevelStore.info)
const earnedRealm = computed<PetRealm>(
  () => PET_REALMS.find((r) => r.id === earned.value.realmId) ?? PET_REALMS[0],
)
function formatTokenCount(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}K`
  return String(Math.round(n))
}
// Default the explorer selection to the fox's real realm/tier once usage loads.
watch(
  () => mascotLevelStore.loaded,
  (ok) => {
    if (!ok) return
    selectedPetRealmId.value = earned.value.realmId
    selectedPetTier.value = earned.value.tier as PetTier
  },
  { immediate: true },
)

const MASCOT_POSITION_STORAGE_KEY = 'devdy.cyberFox.position.v1'
const cyberFoxEnabledOptions = computed(() => [
  { value: 'true', label: t('settings.general.on') },
  { value: 'false', label: t('settings.general.off') },
])
const cyberFoxSoundOptions = computed(() => [
  { value: 'true', label: t('settings.general.on') },
  { value: 'false', label: t('settings.general.off') },
])
const cyberFoxLiteOptions = computed(() => [
  { value: 'auto', label: t('settings.mascot.liteAuto') },
  { value: 'false', label: t('settings.general.off') },
  { value: 'true', label: t('settings.general.on') },
])
const cyberFoxSizeOptions = computed(() => [
  { value: 'sm', label: t('settings.mascot.sizeSmall') },
  { value: 'md', label: t('settings.mascot.sizeMedium') },
  { value: 'lg', label: t('settings.mascot.sizeLarge') },
])
const cyberFoxModeOptions = computed(() => [
  { value: 'in-app', label: t('settings.mascot.modeInApp') },
  { value: 'desktop', label: t('settings.mascot.modeDesktop') },
])
// Installed TTS voices → dropdown options ("" = auto-pick first for the language).
const viVoices = useVoiceList('vi')
const enVoices = useVoiceList('en')
const cyberFoxVoiceOptions = computed(() => [
  { value: '', label: t('settings.mascot.voiceAuto') },
  ...viVoices.value.map((v) => ({ value: v.name, label: `${v.name} (${v.lang})` })),
])
const cyberFoxVoiceEnOptions = computed(() => [
  { value: '', label: t('settings.mascot.voiceAuto') },
  ...enVoices.value.map((v) => ({ value: v.name, label: `${v.name} (${v.lang})` })),
])

// Which speech-bubble variant each preview state should speak in.
const PREVIEW_STATE_VARIANT: Record<CyberFoxPreviewState, MascotBubbleVariant> = {
  idle: 'info',
  thinking: 'thinking',
  loading: 'thinking',
  success: 'success',
  error: 'error',
  permission: 'permission',
}

// Unified preview: selecting a state swaps the animation AND speaks its line +
// plays the matching clip, all inside the preview card. The bubble is kept in a
// LOCAL slot (not the global mascot channel) so testing never disturbs the live
// fox floating elsewhere in the app.
const previewBubble = ref<MascotBubbleMessage | null>(null)
const { speak: speakMascot } = useMascotSpeech()
const { beginSpeaking } = useMascotSpeaking()
let previewBubbleSeq = 0

function selectPreviewState(state: CyberFoxPreviewState) {
  cyberFoxPreviewState.value = state
  const variant = PREVIEW_STATE_VARIANT[state]
  // Pick the line for the current language so the bubble text matches the voice.
  const lang = String(locale.value)
  const line = pickMascotVoice(variant, lang)
  const text = line?.text ?? t('settings.mascot.testBubbleSample')
  previewBubble.value = {
    id: ++previewBubbleSeq,
    text,
    variant,
    duration: 4000,
  }
  // Always demo the mouth flap so the preview reliably shows the effect on every
  // click — even when sound is muted, or when a previous voice is still playing
  // (both players drop overlapping requests). If sound is on and audio actually
  // starts, its own events re-arm the flag to the real clip/utterance length.
  beginSpeaking(1600)
  if (settings.value.cyber_fox_sound === 'true' && speechSupported()) {
    // Both languages speak via browser TTS; if Web Speech isn't available the
    // preview just shows the mouth flap above without any voice.
    speakMascot(text, lang, {
      voiceName:
        lang === 'vi' ? settings.value.cyber_fox_voice_vi : settings.value.cyber_fox_voice_en,
      rate: parseFloat(settings.value.cyber_fox_voice_rate) || 1,
      pitch: parseFloat(settings.value.cyber_fox_voice_pitch) || 1.15,
    })
  }
}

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

/** Format a cache timestamp for the "last refreshed" hint. */
function fmtRefreshed(iso: string | null | undefined): string {
  if (!iso) return ''
  const d = new Date(iso)
  return isNaN(d.getTime()) ? '' : d.toLocaleString()
}
// Reset the translation model when switching to an engine that doesn't offer it.
watch(
  () => settings.value.translate_engine,
  () => {
    if (!translateModelOptions.value.some((o) => o.value === settings.value.translate_model)) {
      settings.value.translate_model = ''
    }
  },
)

const TRANSLATE_TARGET_OPTIONS = [
  { value: 'vi', label: 'Tiếng Việt' },
  { value: 'en', label: 'English' },
  { value: 'ja', label: '日本語 (Japanese)' },
  { value: 'zh', label: '中文 (Chinese)' },
  { value: 'ko', label: '한국어 (Korean)' },
]
const TRANSLATE_STYLE_OPTIONS = computed(() => [
  { value: 'natural', label: t('settings.ai.styleNatural') },
  { value: 'literal', label: t('settings.ai.styleLiteral') },
  { value: 'technical', label: t('settings.ai.styleTechnical') },
  { value: 'formal', label: t('settings.ai.styleFormal') },
  { value: 'casual', label: t('settings.ai.styleCasual') },
])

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

// Launch at login lives in a macOS LaunchAgent, not in the settings table, so
// it is applied on change instead of going through the debounced auto-save.
type LaunchAtLogin = 'off' | 'on' | 'minimized'
const launchAtLogin = ref<LaunchAtLogin>('off')
const launchAtLoginOptions = computed(() => [
  { value: 'off', label: t('settings.general.launchAtLoginOff') },
  { value: 'on', label: t('settings.general.launchAtLoginOn') },
  { value: 'minimized', label: t('settings.general.launchAtLoginMinimized') },
])
type AutostartStatus = { enabled: boolean; minimized: boolean }
const autostartMode = (s: AutostartStatus): LaunchAtLogin =>
  !s.enabled ? 'off' : s.minimized ? 'minimized' : 'on'

async function loadLaunchAtLogin() {
  try {
    launchAtLogin.value = autostartMode(await invoke<AutostartStatus>('autostart_get'))
  } catch {
    // Unsupported platform — leave the select at "off".
  }
}

async function setLaunchAtLogin(mode: LaunchAtLogin) {
  const previous = launchAtLogin.value
  launchAtLogin.value = mode
  try {
    const status = await invoke<AutostartStatus>('autostart_set', {
      enabled: mode !== 'off',
      minimized: mode === 'minimized',
    })
    launchAtLogin.value = autostartMode(status)
    toast.success(t('settings.toast.saved'))
  } catch (e) {
    launchAtLogin.value = previous
    toast.error(String(e))
  }
}

const SECTIONS = [
  { id: 'general', labelKey: 'settings.sections.general', icon: Palette },
  { id: 'mascot', labelKey: 'settings.sections.mascot', icon: Bot },
  { id: 'focus', labelKey: 'settings.sections.focus', icon: Target },
  { id: 'github', labelKey: 'settings.sections.github', icon: Github },
  { id: 'gitlab', labelKey: 'settings.sections.gitlab', icon: Gitlab },
  { id: 'aws', labelKey: 'settings.sections.aws', icon: Cloud },
  { id: 'azure', labelKey: 'settings.sections.azure', icon: CloudCog },
  { id: 'claude', labelKey: 'settings.sections.claude', icon: UserCircle },
  { id: 'engine', labelKey: 'settings.sections.engine', icon: Cpu },
  { id: 'ai', labelKey: 'settings.sections.ai', icon: Sparkles },
  { id: 'google', labelKey: 'settings.sections.google', icon: HardDrive },
  { id: 'usage', labelKey: 'settings.sections.usage', icon: Gauge },
  { id: 'devices', labelKey: 'settings.sections.devices', icon: Radio },
  { id: 'backup', labelKey: 'settings.sections.backup', icon: ArchiveRestore },
  { id: 'inbox', labelKey: 'settings.sections.inbox', icon: Inbox },
  { id: 'slackCustomers', labelKey: 'settings.sections.slackCustomers', icon: UserCheck },
  { id: 'prompts', labelKey: 'settings.sections.prompts', icon: FileText },
] as const
const activeSection = ref<(typeof SECTIONS)[number]['id']>('general')

// Allow deep-linking to a specific section via `/settings?section=google` (used
// by the "Google settings" button on the MCP Servers screen's built-in row).
const route = useRoute()
// Old section ids still deep-linked from elsewhere (`remote` lives in `devices`, Sync became `backup`).
const SECTION_ALIASES: Record<string, string> = { remote: 'devices', sync: 'backup' }
function applySectionFromRoute() {
  let target = route.query.section
  if (typeof target === 'string' && SECTION_ALIASES[target]) target = SECTION_ALIASES[target]
  if (typeof target === 'string' && SECTIONS.some(s => s.id === target)) {
    activeSection.value = target as (typeof SECTIONS)[number]['id']
  }
}
applySectionFromRoute()
watch(() => route.query.section, applySectionFromRoute)
// --- Google accounts (Drive + Gmail via OAuth, multi-account) ---
// The OAuth client (Client ID/Secret) is saved once and reused for every
// account, so adding more accounts only needs a fresh consent — no re-entry.
interface GoogleAccount { id: string; label: string; email: string; scope: string; is_default: boolean; created_at: string }
const googleAccounts = ref<GoogleAccount[]>([])
const googleHasClient = ref(false)
const googleClientId = ref('')
const googleClientSecret = ref('')
const googleNewLabel = ref('')
const googleAdding = ref(false)
const googleError = ref<string | null>(null)
// Reveal the credential form even when creds are already saved (to change them).
const showGoogleClientForm = ref(false)
const googleEditing = ref<string | null>(null)
const googleEditLabel = ref('')

async function loadGoogleStatus() {
  try {
    googleAccounts.value = await invoke<GoogleAccount[]>('list_google_accounts')
    googleHasClient.value = (await invoke<{ has_client: boolean }>('google_client_status')).has_client
  } catch { /* leave defaults */ }
}
async function addGoogleAccount() {
  googleError.value = null
  const label = googleNewLabel.value.trim()
  if (!label) { googleError.value = t('settings.google.enterLabel'); return }
  const needCreds = !googleHasClient.value || showGoogleClientForm.value
  if (needCreds && (!googleClientId.value.trim() || !googleClientSecret.value.trim())) {
    googleError.value = t('settings.google.enterBothCreds')
    return
  }
  googleAdding.value = true
  try {
    await invoke<GoogleAccount>('add_google_account', {
      label,
      ...(needCreds ? { clientId: googleClientId.value.trim(), clientSecret: googleClientSecret.value.trim() } : {}),
    })
    googleNewLabel.value = ''
    googleClientSecret.value = ''
    showGoogleClientForm.value = false
    await loadGoogleStatus()
    toast.success(t('settings.google.accountAdded'))
  } catch (e) {
    googleError.value = String(e)
  } finally {
    googleAdding.value = false
  }
}
async function removeGoogleAccount(acc: GoogleAccount) {
  if (!(await confirm({ title: t('settings.google.removeTitle', { label: acc.label }), message: t('settings.google.removeMessage') }))) return
  try {
    await invoke('delete_google_account', { id: acc.id })
    await loadGoogleStatus()
    toast.success(t('settings.google.accountRemoved'))
  } catch (e) { googleError.value = String(e) }
}
async function saveGoogleRename(acc: GoogleAccount) {
  const label = googleEditLabel.value.trim()
  if (!label || label === acc.label) { googleEditing.value = null; return }
  try {
    await invoke('rename_google_account', { id: acc.id, label })
    googleEditing.value = null
    await loadGoogleStatus()
  } catch (e) { googleError.value = String(e) }
}
async function makeGoogleDefault(acc: GoogleAccount) {
  try {
    await invoke('set_default_google_account', { id: acc.id })
    await loadGoogleStatus()
  } catch (e) { googleError.value = String(e) }
}
async function forgetGoogleClient() {
  if (!(await confirm({ title: t('settings.google.forgetTitle'), message: t('settings.google.forgetMessage') }))) return
  try {
    await invoke('google_forget_client')
    googleClientId.value = ''
    googleClientSecret.value = ''
    showGoogleClientForm.value = false
    await loadGoogleStatus()
    toast.success(t('settings.google.credsRemoved'))
  } catch (e) { googleError.value = String(e) }
}

// --- Google validate / re-login (mirrors the AWS section) ---
interface GoogleValidation { email: string; scope: string; missing_scopes: string[] }
// Short, human-readable label for a Google scope URL (last path segment).
function scopeLabel(scope: string): string {
  return scope.split('/').pop() || scope
}
const GOOGLE_LOGIN_REQUIRED = 'GOOGLE_LOGIN_REQUIRED'
const googleValidations = ref<Record<string, GoogleValidation>>({})
const googleAccountError = ref<Record<string, string>>({})
const googleLoginNeeded = ref<Record<string, boolean>>({})
const googleBusyAccount = ref<string | null>(null)

async function handleValidateGoogle(id: string) {
  googleBusyAccount.value = id
  googleAccountError.value[id] = ''
  googleLoginNeeded.value[id] = false
  delete googleValidations.value[id]
  try {
    googleValidations.value[id] = await invoke<GoogleValidation>('validate_google_account', { id })
    await loadGoogleStatus()
  } catch (e) {
    // "Needs login" is a state (amber notice), not a hard error (red).
    if (String(e).includes(GOOGLE_LOGIN_REQUIRED)) {
      googleLoginNeeded.value[id] = true
    } else {
      googleAccountError.value[id] = String(e)
    }
  } finally {
    googleBusyAccount.value = null
  }
}

async function handleGoogleReauth(id: string) {
  googleBusyAccount.value = id
  googleAccountError.value[id] = ''
  try {
    await invoke<GoogleAccount>('reauth_google_account', { id })
    googleLoginNeeded.value[id] = false
    await loadGoogleStatus()
    // Re-validate straight away so a successful login turns the row green.
    await handleValidateGoogle(id)
  } catch (e) {
    googleAccountError.value[id] = String(e)
  } finally {
    if (googleBusyAccount.value === id) googleBusyAccount.value = null
  }
}

const ghCount = computed(() => ghStore.accounts.length)
const glCount = computed(() => glStore.accounts.length)
const awsCount = computed(() => awsStore.accounts.length)
// The Azure section component owns its own fetch; the store is shared for the badge.
const azureStore = useAzureAccountsStore()
const azureCount = computed(() => azureStore.accounts.length)

// --- GitHub accounts ---
const ghStore = useGithubAccountsStore()
const ghBoardsStore = useGithubBoardsStore()
const projectsStore = useProjectsStore()
const newLabel = ref('')
const newPat = ref('')
const adding = ref(false)
const addError = ref<string | null>(null)
// Per-account UI state keyed by account id.
const editLabel = ref<Record<string, string>>({})
const editPat = ref<Record<string, string>>({})
const editing = ref<string | null>(null)
const validations = ref<Record<string, PatValidation>>({})
const accountError = ref<Record<string, string>>({})
const busyAccount = ref<string | null>(null)

async function handleAddAccount() {
  if (!newLabel.value.trim() || !newPat.value.trim()) return
  adding.value = true
  addError.value = null
  try {
    await ghStore.create(newLabel.value.trim(), newPat.value.trim())
    newLabel.value = ''
    newPat.value = ''
    toast.success(t('settings.github.accountAdded'))
  } catch (e) {
    addError.value = String(e)
  } finally {
    adding.value = false
  }
}

function startEdit(id: string, label: string) {
  editing.value = id
  editLabel.value[id] = label
  editPat.value[id] = ''
}

async function handleSaveEdit(id: string) {
  busyAccount.value = id
  accountError.value[id] = ''
  try {
    await ghStore.update(id, editLabel.value[id]?.trim() || '', editPat.value[id])
    editing.value = null
    toast.success(t('settings.github.accountUpdated'))
  } catch (e) {
    accountError.value[id] = String(e)
  } finally {
    busyAccount.value = null
  }
}

async function handleValidate(id: string) {
  busyAccount.value = id
  accountError.value[id] = ''
  delete validations.value[id]
  try {
    validations.value[id] = await ghStore.validate(id)
  } catch (e) {
    accountError.value[id] = String(e)
  } finally {
    busyAccount.value = null
  }
}

async function handleDeleteAccount(id: string) {
  if (!(await confirm({
    title: t('settings.github.deleteTitle'),
    message: t('settings.github.deleteMessage'),
    confirmLabel: t('common.delete'),
  }))) return
  try {
    await ghStore.remove(id)
    toast.success(t('settings.github.accountDeleted'))
  } catch (e) {
    toast.error(String(e))
  }
}

// --- GitLab accounts (mirror of GitHub, plus host + email) ---
const glStore = useGitlabAccountsStore()
const glNewLabel = ref('')
const glNewPat = ref('')
const glNewHost = ref('')
const glNewEmail = ref('')
const glAdding = ref(false)
const glAddError = ref<string | null>(null)
const glEditLabel = ref<Record<string, string>>({})
const glEditPat = ref<Record<string, string>>({})
const glEditHost = ref<Record<string, string>>({})
const glEditEmail = ref<Record<string, string>>({})
const glEditing = ref<string | null>(null)
const glValidations = ref<Record<string, GitlabPatValidation>>({})
const glAccountError = ref<Record<string, string>>({})
const glBusyAccount = ref<string | null>(null)

async function handleAddGitlabAccount() {
  if (!glNewLabel.value.trim() || !glNewPat.value.trim()) return
  glAdding.value = true
  glAddError.value = null
  try {
    await glStore.create(
      glNewLabel.value.trim(),
      glNewPat.value.trim(),
      glNewHost.value.trim(),
      glNewEmail.value.trim(),
    )
    glNewLabel.value = ''
    glNewPat.value = ''
    glNewHost.value = ''
    glNewEmail.value = ''
    toast.success(t('settings.github.accountAdded'))
  } catch (e) {
    glAddError.value = String(e)
  } finally {
    glAdding.value = false
  }
}

function startGitlabEdit(id: string, label: string, host: string | null, email: string | null) {
  glEditing.value = id
  glEditLabel.value[id] = label
  glEditPat.value[id] = ''
  glEditHost.value[id] = host ?? ''
  glEditEmail.value[id] = email ?? ''
}

async function handleSaveGitlabEdit(id: string) {
  glBusyAccount.value = id
  glAccountError.value[id] = ''
  try {
    await glStore.update(
      id,
      glEditLabel.value[id]?.trim() || '',
      glEditPat.value[id],
      glEditHost.value[id],
      glEditEmail.value[id],
    )
    glEditing.value = null
    toast.success(t('settings.github.accountUpdated'))
  } catch (e) {
    glAccountError.value[id] = String(e)
  } finally {
    glBusyAccount.value = null
  }
}

async function handleValidateGitlab(id: string) {
  glBusyAccount.value = id
  glAccountError.value[id] = ''
  delete glValidations.value[id]
  try {
    glValidations.value[id] = await glStore.validate(id)
  } catch (e) {
    glAccountError.value[id] = String(e)
  } finally {
    glBusyAccount.value = null
  }
}

async function handleDeleteGitlabAccount(id: string) {
  if (!(await confirm({
    title: t('settings.gitlab.deleteTitle'),
    message: t('settings.gitlab.deleteMessage'),
    confirmLabel: t('common.delete'),
  }))) return
  try {
    await glStore.remove(id)
    toast.success(t('settings.github.accountDeleted'))
  } catch (e) {
    toast.error(String(e))
  }
}

// --- AWS accounts (profile/SSO only) ---
const awsStore = useAwsAccountsStore()
const awsEditLabel = ref<Record<string, string>>({})
const awsEditRegion = ref<Record<string, string>>({})
const awsEditProfileName = ref<Record<string, string>>({})
const awsEditTags = ref<Record<string, string>>({})
const awsEditing = ref<string | null>(null)
const awsValidations = ref<Record<string, AwsValidation>>({})
const awsAccountError = ref<Record<string, string>>({})
const awsBusyAccount = ref<string | null>(null)
// Accounts whose last validation failed because their SSO token needs refreshing.
const awsSsoLoginNeeded = ref<Record<string, boolean>>({})
const awsSsoLoggingIn = ref<string | null>(null) // account whose browser SSO flow is open

// Local ~/.aws profiles available to add, one click each.
const awsProfiles = ref<AwsProfileInfo[]>([])
const awsProfilesLoading = ref(false)
const awsAddError = ref<string | null>(null)
const awsAddingProfile = ref<string | null>(null) // profile name currently being added
const awsSsoLoginProfile = ref<string | null>(null) // profile whose token needs a refresh

async function loadAwsProfiles() {
  awsProfilesLoading.value = true
  try {
    awsProfiles.value = await awsStore.listProfiles()
  } catch (e) {
    awsAddError.value = String(e)
  } finally {
    awsProfilesLoading.value = false
  }
}

// Profiles not already linked (compared by profile name).
const addableAwsProfiles = computed(() => {
  const used = new Set(awsStore.accounts.map((a) => a.profile_name).filter(Boolean))
  return awsProfiles.value.filter((p) => !used.has(p.name))
})

// SSO login stays available on every SSO account so a token can be refreshed
// before it expires. Until ~/.aws profiles load, assume a profile may be SSO.
function awsCanSsoLogin(acc: { id: string; profile_name: string | null }): boolean {
  if (awsSsoLoginNeeded.value[acc.id]) return true
  if (!acc.profile_name) return false
  const p = awsProfiles.value.find((x) => x.name === acc.profile_name)
  return p ? p.isSso : true
}

function awsProfileCaption(p: AwsProfileInfo): string {
  const parts: string[] = []
  if (p.isSso) {
    parts.push(p.ssoRoleName ?? 'SSO')
    if (p.ssoAccountId) parts.push(p.ssoAccountId)
  } else {
    parts.push(t('settings.aws.profileNonSso'))
  }
  if (p.region) parts.push(p.region)
  return parts.join(' · ')
}

async function handleQuickAddProfile(p: AwsProfileInfo) {
  awsAddingProfile.value = p.name
  awsAddError.value = null
  awsSsoLoginProfile.value = null
  try {
    await awsStore.create({ label: p.name, region: p.region ?? undefined, profileName: p.name })
    toast.success(t('settings.github.accountAdded'))
  } catch (e) {
    if (isSsoLoginRequired(e)) awsSsoLoginProfile.value = p.name
    else awsAddError.value = String(e)
  } finally {
    awsAddingProfile.value = null
  }
}

// The profile's SSO token expired → run `aws sso login`, then retry the add.
async function handleQuickAddSsoLogin(p: AwsProfileInfo) {
  awsAddingProfile.value = p.name
  awsAddError.value = null
  try {
    await awsStore.ssoLoginProfile(p.name)
    awsSsoLoginProfile.value = null
    await awsStore.create({ label: p.name, region: p.region ?? undefined, profileName: p.name })
    toast.success(t('settings.github.accountAdded'))
  } catch (e) {
    if (isSsoLoginRequired(e)) awsSsoLoginProfile.value = p.name
    else awsAddError.value = String(e)
  } finally {
    awsAddingProfile.value = null
  }
}

function awsPayloadForEdit(id: string): AwsAccountPayload {
  return {
    label: awsEditLabel.value[id]?.trim() || '',
    region: awsEditRegion.value[id]?.trim() || 'ap-northeast-1',
    profileName: awsEditProfileName.value[id]?.trim(),
    tags: awsEditTags.value[id]?.trim(),
  }
}
function onAwsEditProfilePicked(id: string, p: AwsProfileInfo) {
  if (p.region) awsEditRegion.value[id] = p.region
  if (!awsEditLabel.value[id]?.trim()) awsEditLabel.value[id] = p.name
}

function startAwsEdit(acc: { id: string; label: string; region: string; profile_name: string | null; tags: string | null }) {
  awsEditing.value = acc.id
  awsEditLabel.value[acc.id] = acc.label
  awsEditRegion.value[acc.id] = acc.region
  awsEditProfileName.value[acc.id] = acc.profile_name ?? ''
  awsEditTags.value[acc.id] = acc.tags ?? ''
}

async function handleSaveAwsEdit(id: string) {
  awsBusyAccount.value = id
  awsAccountError.value[id] = ''
  try {
    await awsStore.update(id, awsPayloadForEdit(id))
    awsEditing.value = null
    toast.success(t('settings.github.accountUpdated'))
  } catch (e) {
    awsAccountError.value[id] = String(e)
  } finally {
    awsBusyAccount.value = null
  }
}

async function handleValidateAws(id: string) {
  awsBusyAccount.value = id
  awsAccountError.value[id] = ''
  awsSsoLoginNeeded.value[id] = false
  delete awsValidations.value[id]
  try {
    awsValidations.value[id] = await awsStore.validate(id)
  } catch (e) {
    // "Needs login" is a state (amber notice), not a hard error (red).
    if (isSsoLoginRequired(e)) {
      awsSsoLoginNeeded.value[id] = true
    } else {
      awsAccountError.value[id] = String(e)
    }
  } finally {
    awsBusyAccount.value = null
  }
}

async function handleAwsSsoLogin(id: string) {
  awsBusyAccount.value = id
  awsAccountError.value[id] = ''
  awsSsoLoggingIn.value = id
  try {
    await awsStore.ssoLogin(id)
    awsSsoLoggingIn.value = null
    awsSsoLoginNeeded.value[id] = false
    // Re-validate straight away so a successful login turns the row green.
    await handleValidateAws(id)
  } catch (e) {
    awsAccountError.value[id] = String(e)
  } finally {
    if (awsSsoLoggingIn.value === id) awsSsoLoggingIn.value = null
    if (awsBusyAccount.value === id) awsBusyAccount.value = null
  }
}

async function handleDeleteAwsAccount(id: string) {
  if (!(await confirm({
    title: t('settings.aws.deleteTitle'),
    message: t('settings.aws.deleteMessage'),
    confirmLabel: t('common.delete'),
  }))) return
  try {
    await awsStore.remove(id)
    toast.success(t('settings.github.accountDeleted'))
  } catch (e) {
    toast.error(String(e))
  }
}

// --- Claude accounts (multi-account via CLAUDE_CONFIG_DIR) ---
const claudeStore = useClaudeAccountsStore()
const claudeNewLabel = ref('')
const claudeAdding = ref(false)
const claudeAddError = ref<string | null>(null)
const claudeEditing = ref<string | null>(null)
const claudeEditLabel = ref<Record<string, string>>({})
const claudeBusyAccount = ref<string | null>(null)
const claudeAccountError = ref<Record<string, string>>({})
// Last validation result per account, shown inline (mirrors the AWS section)
// instead of via a toast.
const claudeValidations = ref<Record<string, ClaudeValidation>>({})

function claudeStatusTone(status: string): string {
  switch (status) {
    case 'ready': return 'text-success'
    case 'needs_login': return 'text-warning'
    case 'error': return 'text-destructive'
    default: return 'text-muted-foreground'
  }
}

// Label of the account the balancer currently suggests as default.
const balanceRecommendedLabel = computed(() => {
  const id = claudeStore.balance?.recommended_id
  return claudeStore.accounts.find((a) => a.id === id)?.label ?? ''
})
// Whether the balancer is flagging a worthwhile swap off the current default.
const showBalanceSuggestion = computed(() => {
  const b = claudeStore.balance
  return !!b && b.should_swap && !!b.recommended_id
    && b.recommended_id !== b.current_default_id
})

// Re-read the balance verdict shortly after the balance settings change (the
// backend reads them from the DB, so wait out the debounced persist above).
watch(
  () => [
    settings.value.claude_auto_balance,
    settings.value.claude_auto_balance_swap_threshold_pct,
    settings.value.claude_auto_balance_min_swap_minutes,
  ],
  () => {
    if (loading.value) return
    setTimeout(() => claudeStore.fetchBalance(), 700)
  },
)

async function handleAddClaudeAccount() {
  const label = claudeNewLabel.value.trim()
  if (!label) return
  claudeAdding.value = true
  claudeAddError.value = null
  try {
    const acc = await claudeStore.create(label)
    claudeNewLabel.value = ''
    toast.success(t('settings.claude.accountAdded'))
    // Immediately start the browser login for the fresh profile.
    void startClaudeLogin(acc.id)
  } catch (e) {
    claudeAddError.value = String(e)
  } finally {
    claudeAdding.value = false
  }
}

function startClaudeEdit(acc: { id: string; label: string }) {
  claudeEditing.value = acc.id
  claudeEditLabel.value[acc.id] = acc.label
}

async function handleSaveClaudeEdit(id: string) {
  claudeBusyAccount.value = id
  claudeAccountError.value[id] = ''
  try {
    await claudeStore.rename(id, claudeEditLabel.value[id]?.trim() || '')
    claudeEditing.value = null
    toast.success(t('settings.github.accountUpdated'))
  } catch (e) {
    claudeAccountError.value[id] = String(e)
  } finally {
    claudeBusyAccount.value = null
  }
}

// `claude auth login` runs in the background and opens the browser; the
// command resolves when the CLI exits. If the browser can't reach the CLI's
// localhost callback, the manual-login page shows a code the user pastes here.
const claudeLoginWaiting = ref<Record<string, boolean>>({})
const claudeLoginUrl = ref<Record<string, string>>({})
const claudeLoginCode = ref<Record<string, string>>({})
let unlistenClaudeLoginUrl: UnlistenFn | null = null

async function startClaudeLogin(id: string) {
  if (claudeLoginWaiting.value[id]) return
  claudeAccountError.value[id] = ''
  delete claudeValidations.value[id]
  claudeLoginWaiting.value[id] = true
  toast.info(t('settings.claude.loginStarted'))
  try {
    const result = await claudeStore.login(id)
    claudeValidations.value[id] = result
    if (result.logged_in) toast.success(t('settings.claude.loginDetected', { email: result.email ?? '' }))
  } catch (e) {
    const msg = String(e)
    if (!msg.includes('cancelled')) claudeAccountError.value[id] = msg
  } finally {
    delete claudeLoginWaiting.value[id]
    delete claudeLoginUrl.value[id]
    delete claudeLoginCode.value[id]
  }
}

function handleClaudeLogin(id: string) {
  void startClaudeLogin(id)
}

async function handleSubmitClaudeCode(id: string) {
  const code = claudeLoginCode.value[id]?.trim()
  if (!code) return
  try {
    await claudeStore.submitLoginCode(id, code)
    claudeLoginCode.value[id] = ''
  } catch (e) {
    claudeAccountError.value[id] = String(e)
  }
}

async function handleCancelClaudeLogin(id: string) {
  await claudeStore.cancelLogin(id).catch(() => {})
}

function openClaudeLoginUrl(id: string) {
  const url = claudeLoginUrl.value[id]
  if (url) void openUrl(url).catch(() => {})
}

async function handleValidateClaude(id: string) {
  claudeBusyAccount.value = id
  claudeAccountError.value[id] = ''
  delete claudeValidations.value[id]
  try {
    claudeValidations.value[id] = await claudeStore.validate(id)
  } catch (e) {
    claudeAccountError.value[id] = String(e)
  } finally {
    claudeBusyAccount.value = null
  }
}

async function handleSetDefaultClaude(id: string) {
  try {
    await claudeStore.setDefault(id)
    // The desktop badge follows the default account — refresh it now.
    budget.refresh()
  } catch (e) {
    toast.error(String(e))
  }
}

async function handleDeleteClaudeAccount(id: string) {
  if (!(await confirm({
    title: t('settings.claude.deleteTitle'),
    message: t('settings.claude.deleteMessage'),
    confirmLabel: t('common.delete'),
  }))) return
  try {
    await claudeStore.remove(id)
    toast.success(t('settings.github.accountDeleted'))
  } catch (e) {
    toast.error(String(e))
  }
}

onMounted(async () => {
  try {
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
    savedPrompts.value = parseSavedPrompts(settings.value.saved_prompts)
    loadLaunchAtLogin()
    await ghStore.fetch()
    // Boards list under each account; projects give the "used by N" counts.
    void ghBoardsStore.fetch()
    void projectsStore.fetchProjects()
    await glStore.fetch()
    await awsStore.fetch()
    loadAwsProfiles()
    await claudeStore.fetch()
    await loadGoogleStatus()
    budget.refresh()
    unlistenPlanUsage = await listen<{ provider?: string }>('plan_usage_updated', (e) => {
      // Claude plan usage feeds the budget guardrail verdict — keep the badge synced.
      if (e.payload?.provider !== 'codex' && !budget.refreshingPlan) budget.refresh()
    })
    unlistenBudgetStatus = await listen('budget_status_updated', () => budget.refresh())
    // Auto-balancer swapped the default account → refresh the list + star + badge.
    unlistenDefaultChanged = await listen('claude_default_changed', () => claudeStore.fetch())
    unlistenClaudeLoginUrl = await listen<{ accountId: string; url: string }>('claude_login_url', (e) => {
      if (claudeLoginWaiting.value[e.payload.accountId]) claudeLoginUrl.value[e.payload.accountId] = e.payload.url
    })
    // Hydrate the persisted model caches (no discovery — refresh is manual).
    modelCatalog.ensureLoaded().catch(() => {})
  } finally {
    loading.value = false
  }
})

onUnmounted(() => {
  if (unlistenPlanUsage) unlistenPlanUsage()
  if (unlistenBudgetStatus) unlistenBudgetStatus()
  if (unlistenDefaultChanged) unlistenDefaultChanged()
  if (unlistenScale) unlistenScale()
  if (unlistenClaudeLoginUrl) unlistenClaudeLoginUrl()
  // Don't leave a background `claude auth login` behind a screen that's gone.
  for (const id of Object.keys(claudeLoginWaiting.value)) void claudeStore.cancelLogin(id).catch(() => {})
  // Don't lose a prompt edit made within the debounce window before leaving.
  if (savedPromptsTimer) {
    clearTimeout(savedPromptsTimer)
    flushSavedPrompts()
  }
})

function applyColorTheme(theme: string) {
  const t = theme && theme !== 'default' ? theme : ''
  if (t) document.documentElement.setAttribute('data-theme', t)
  else document.documentElement.removeAttribute('data-theme')
  applySystemAccent(t)
}

const uiScaleOptions = UI_SCALE_STEPS.map((s) => ({ value: String(s), label: `${s}%` }))
const readingSizeOptions = READING_SIZES.map((px) => ({ value: String(px), label: `${px}px` }))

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

async function resetAppearance() {
  if (!(await confirm({
    title: t('settings.general.resetAppearanceTitle'),
    message: t('settings.general.resetAppearanceMessage'),
    confirmLabel: t('settings.general.resetAppearance'),
  }))) return
  // The watchers above apply each value; the auto-save persists them.
  Object.assign(settings.value, APPEARANCE_DEFAULTS)
}

function resetCyberFoxPosition() {
  try {
    localStorage.removeItem(MASCOT_POSITION_STORAGE_KEY)
    window.dispatchEvent(new CustomEvent('devdy:cyber-fox-reset-position'))
    toast.success(t('settings.mascot.positionReset'))
  } catch (e) {
    toast.error(String(e))
  }
}

// ── Saved prompt library ──────────────────────────────────────────────────
// Edited as a list here, stored as a JSON string in the `saved_prompts` setting.
// The generic auto-save below waits 400ms, which is far too eager while typing a
// multi-line prompt body — it fires (and toasts) between words. Give this field
// its own, longer debounce and persist from it directly.
const savedPrompts = ref<SavedPrompt[]>([])
const SAVED_PROMPTS_DEBOUNCE_MS = 1500
let savedPromptsTimer: ReturnType<typeof setTimeout> | null = null

function flushSavedPrompts() {
  savedPromptsTimer = null
  const next = serializeSavedPrompts(savedPrompts.value)
  if (next === settings.value.saved_prompts) return
  settings.value.saved_prompts = next
  // Persist directly: `watch(settings)` is stopped once this view unmounts, so
  // relying on it would silently drop a flush that lands after navigation.
  // It re-runs harmlessly — persistChanges() no-ops when nothing differs.
  persistChanges()
}

watch(savedPrompts, () => {
  if (loading.value) return
  if (savedPromptsTimer) clearTimeout(savedPromptsTimer)
  savedPromptsTimer = setTimeout(flushSavedPrompts, SAVED_PROMPTS_DEBOUNCE_MS)
}, { deep: true })

// Library items render as a collapsed list and expand only when clicked, so a
// long library stays scannable. Only one row is open at a time.
const expandedPromptId = ref<string | null>(null)

function togglePrompt(id: string) {
  expandedPromptId.value = expandedPromptId.value === id ? null : id
}

// Drag a row's grip to reorder; the array order is the order the composer
// picker lists them in.
const savedPromptsListRef = ref<HTMLElement | null>(null)
const { dragFrom: promptDragFrom, start: startPromptDrag, itemStyle: promptRowStyle } = useDragSort({
  container: savedPromptsListRef,
  onDrop: (from, to) => {
    const list = savedPrompts.value
    const [moved] = list.splice(from, 1)
    if (moved) list.splice(to, 0, moved)
  },
})

function addSavedPrompt() {
  const id = newPromptId()
  savedPrompts.value.push({ id, title: '', body: '' })
  expandedPromptId.value = id // open the empty row so it can be filled in
}

async function removeSavedPrompt(id: string) {
  if (!(await confirm({
    title: t('settings.prompts.deleteTitle'),
    message: t('settings.prompts.deleteMessage'),
    confirmLabel: t('common.delete'),
  }))) return
  savedPrompts.value = savedPrompts.value.filter((p) => p.id !== id)
  if (expandedPromptId.value === id) expandedPromptId.value = null
}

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
watch(() => settings.value.color_theme, (v) => {
  if (!loading.value) applyColorTheme(v)
})
// Apply language instantly (don't wait for the debounced save).
watch(() => settings.value.language, (v) => {
  if (!loading.value) setLocale(v)
})
</script>

<template>
  <div class="@container/screen flex flex-col h-full">
    <!-- Header -->
    <PageHeader :title="t('settings.title')" />

    <!-- Content -->
    <div class="flex-1 flex min-h-0">
      <!-- Section nav (icons only in a narrow pane) -->
      <nav class="w-12 shrink-0 border-r border-border/60 p-1.5 overflow-auto @[40rem]/screen:w-48 @[40rem]/screen:p-3">
        <button
          v-for="s in SECTIONS"
          :key="s.id"
          class="w-full flex items-center justify-center gap-2.5 px-0 py-2 mb-0.5 text-xs rounded-md transition-colors cursor-pointer text-left @[40rem]/screen:justify-start @[40rem]/screen:px-2.5"
          :title="t(s.labelKey)"
          :aria-label="t(s.labelKey)"
          :class="activeSection === s.id
            ? 'bg-accent text-foreground font-medium'
            : 'text-muted-foreground hover:bg-accent/50 hover:text-foreground'"
          @click="activeSection = s.id"
        >
          <component :is="s.icon" class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
          <span class="hidden truncate @[40rem]/screen:block">{{ t(s.labelKey) }}</span>
          <span
            v-if="s.id === 'github' && ghCount"
            class="ml-auto hidden text-[10px] tabular-nums text-muted-foreground @[40rem]/screen:inline"
          >{{ ghCount }}</span>
          <span
            v-if="s.id === 'gitlab' && glCount"
            class="ml-auto hidden text-[10px] tabular-nums text-muted-foreground @[40rem]/screen:inline"
          >{{ glCount }}</span>
          <span
            v-if="s.id === 'aws' && awsCount"
            class="ml-auto hidden text-[10px] tabular-nums text-muted-foreground @[40rem]/screen:inline"
          >{{ awsCount }}</span>
          <span
            v-if="s.id === 'azure' && azureCount"
            class="ml-auto hidden text-[10px] tabular-nums text-muted-foreground @[40rem]/screen:inline"
          >{{ azureCount }}</span>
        </button>
      </nav>

      <!-- Active section panel -->
      <div class="@container/panel flex-1 overflow-auto p-3 min-w-0 @[40rem]/screen:p-6">
        <!-- Loading skeleton -->
        <div v-if="loading" class="max-w-lg space-y-4">
          <div v-for="i in 3" :key="i" class="h-28 bg-card rounded-lg border border-border animate-pulse" />
        </div>

        <div v-else :class="activeSection === 'mascot' ? 'max-w-4xl' : 'max-w-lg'">

        <!-- General section -->
        <Card v-show="activeSection === 'general'" body-class="p-4 space-y-4">
          <template #header>
            <Palette class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
            <span class="text-xs font-semibold">{{ t('settings.sections.general') }}</span>
          </template>
            <div class="space-y-1.5">
              <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.language') }}</label>
              <AppSelect
                size="sm"
                v-model="settings.language"
                :options="SUPPORTED_LOCALES.map((l) => ({ value: l.value, label: l.label }))"
              />
            </div>
            <div class="space-y-1.5">
              <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.general.theme') }}</label>
              <AppSelect
                size="sm"
                v-model="settings.theme"
                :options="[
                  { value: 'system', label: t('settings.general.themeSystem') },
                  { value: 'light', label: t('settings.general.themeLight') },
                  { value: 'dark', label: t('settings.general.themeDark') },
                ]"
              />
            </div>
            <div class="space-y-1.5">
              <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.general.colorTheme') }}</label>
              <p class="text-[11px] text-muted-foreground">{{ t('settings.general.colorThemeHint') }}</p>
              <ColorThemePicker v-model="settings.color_theme" />
            </div>
            <div class="space-y-1.5">
              <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.general.animatedBackground') }}</label>
              <AppSelect
                size="sm"
                v-model="settings.animated_background"
                :options="[
                  { value: 'true', label: t('settings.general.on') },
                  { value: 'false', label: t('settings.general.off') },
                ]"
              />
              <p class="text-[11px] text-muted-foreground">{{ t('settings.general.animatedBackgroundHint') }}</p>
            </div>
            <div class="space-y-1.5">
              <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.general.uiScale') }}</label>
              <AppSelect size="sm" v-model="settings.ui_scale" :options="uiScaleOptions" />
              <p class="text-[11px] text-muted-foreground">{{ t('settings.general.uiScaleHint') }}</p>
            </div>
            <div class="space-y-1.5">
              <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.general.readingTextSize') }}</label>
              <AppSelect size="sm" v-model="settings.reading_text_size" :options="readingSizeOptions" />
              <p class="text-[11px] text-muted-foreground">{{ t('settings.general.readingTextSizeHint') }}</p>
            </div>
            <Button variant="outline" size="sm" @click="resetAppearance">
              <RotateCcw class="h-3.5 w-3.5" :stroke-width="1.75" />
              {{ t('settings.general.resetAppearance') }}
            </Button>
            <div class="space-y-1.5">
              <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.general.terminalApp') }}</label>
              <AppSelect
                size="sm"
                v-model="settings.terminal_app"
                :options="[
                  { value: 'terminal', label: t('settings.general.terminalDefault') },
                  { value: 'iterm', label: t('settings.general.terminalIterm') },
                ]"
              />
            </div>
            <div class="space-y-1.5">
              <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.general.quitPolicy') }}</label>
              <AppSelect
                size="sm"
                v-model="settings.quit_background_policy"
                :options="[
                  { value: 'ask', label: t('settings.general.quitPolicyAsk') },
                  { value: 'stop_all', label: t('settings.general.quitPolicyStopAll') },
                  { value: 'keep_leftovers', label: t('settings.general.quitPolicyKeep') },
                ]"
              />
              <p class="text-[11px] text-muted-foreground">{{ t('settings.general.quitPolicyHint') }}</p>
            </div>
            <div class="space-y-1.5">
              <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.general.launchAtLogin') }}</label>
              <AppSelect
                size="sm"
                :model-value="launchAtLogin"
                :options="launchAtLoginOptions"
                @update:model-value="(v) => setLaunchAtLogin(v as LaunchAtLogin)"
              />
              <p class="text-[11px] text-muted-foreground">{{ t('settings.general.launchAtLoginHint') }}</p>
            </div>
        </Card>

        <!-- Windows & tabs (surfaces): saves its own keys -->
        <WindowTabsSettings v-show="activeSection === 'general'" class="mt-4" />

        <!-- DY Mascot section -->
        <Card v-show="activeSection === 'mascot'" body-class="p-4 space-y-5">
          <template #header>
            <Bot class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
            <span class="text-xs font-semibold">{{ t('settings.mascot.title') }}</span>
          </template>

          <div class="grid gap-5 @[44rem]/panel:grid-cols-[minmax(0,1fr)_300px] @[44rem]/panel:items-start">
            <!-- LEFT column. Visual order via `order-*`: the realm/level preview
                 sits at the TOP (next to the live fox on the right), the config
                 controls drop below the divider. -->
            <div class="flex flex-col gap-4 min-w-0">
          <div class="order-3 grid gap-x-4 gap-y-3 @[28rem]/panel:grid-cols-2">
            <div class="space-y-1.5">
              <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">
                {{ t('settings.mascot.enabled') }}
              </label>
              <AppSelect size="sm" v-model="settings.cyber_fox_enabled" :options="cyberFoxEnabledOptions" />
              <p class="text-[11px] text-muted-foreground leading-relaxed">
                {{ t('settings.mascot.enabledHint') }}
              </p>
            </div>

            <div class="space-y-1.5">
              <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">
                {{ t('settings.mascot.mode') }}
              </label>
              <AppSelect size="sm" v-model="settings.cyber_fox_mode" :options="cyberFoxModeOptions" />
              <p class="text-[11px] text-muted-foreground leading-relaxed">
                {{ t('settings.mascot.modeHint') }}
              </p>
            </div>

            <div class="space-y-1.5">
              <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">
                {{ t('settings.mascot.sound') }}
              </label>
              <AppSelect size="sm" v-model="settings.cyber_fox_sound" :options="cyberFoxSoundOptions" />
              <p class="text-[11px] text-muted-foreground leading-relaxed">
                {{ t('settings.mascot.soundHint') }}
              </p>
            </div>

            <div class="space-y-1.5">
              <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">
                {{ t('settings.mascot.agentSpeech') }}
              </label>
              <AppSelect size="sm" v-model="settings.mascot_speech_enabled" :options="cyberFoxSoundOptions" />
              <p class="text-[11px] text-muted-foreground leading-relaxed">
                {{ t('settings.mascot.agentSpeechHint') }}
              </p>
            </div>

            <div class="space-y-1.5">
              <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">
                {{ t('settings.mascot.lite') }}
              </label>
              <AppSelect size="sm" v-model="settings.cyber_fox_lite" :options="cyberFoxLiteOptions" />
              <p class="text-[11px] text-muted-foreground leading-relaxed">
                {{ t('settings.mascot.liteHint') }}
              </p>
            </div>

            <div class="@[28rem]/panel:col-span-2 grid gap-3 @[28rem]/panel:grid-cols-[1fr_auto] @[28rem]/panel:items-end">
              <div class="space-y-1.5">
                <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">
                  {{ t('settings.mascot.size') }}
                </label>
                <AppSelect size="sm" v-model="settings.cyber_fox_size" :options="cyberFoxSizeOptions" />
              </div>
              <Button variant="outline" size="sm" @click="resetCyberFoxPosition">
                <RotateCcw class="h-3.5 w-3.5" :stroke-width="1.75" />
                {{ t('settings.mascot.resetPosition') }}
              </Button>
            </div>

            <!-- TTS voices — the fox speaks the bubble text with the system voice
                 matching the app language (English or Vietnamese). -->
            <div class="space-y-1.5">
              <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">
                {{ t('settings.mascot.voiceEn') }}
              </label>
              <AppSelect size="sm" v-model="settings.cyber_fox_voice_en" :options="cyberFoxVoiceEnOptions" />
            </div>

            <div class="space-y-1.5">
              <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">
                {{ t('settings.mascot.voice') }}
              </label>
              <AppSelect size="sm" v-model="settings.cyber_fox_voice_vi" :options="cyberFoxVoiceOptions" />
            </div>

            <p class="@[28rem]/panel:col-span-2 -mt-1 text-[11px] text-muted-foreground leading-relaxed">
              {{ t('settings.mascot.voiceHint') }}
            </p>

            <div class="space-y-1.5">
              <label class="flex items-center justify-between text-[11px] font-medium text-muted-foreground uppercase tracking-wider">
                <span>{{ t('settings.mascot.voiceRate') }}</span>
                <span class="tabular-nums normal-case">{{ Number(settings.cyber_fox_voice_rate).toFixed(2) }}×</span>
              </label>
              <Input
                type="range"
                min="0.5"
                max="1.8"
                step="0.05"
                v-model="settings.cyber_fox_voice_rate"
              />
            </div>

            <div class="space-y-1.5">
              <label class="flex items-center justify-between text-[11px] font-medium text-muted-foreground uppercase tracking-wider">
                <span>{{ t('settings.mascot.voicePitch') }}</span>
                <span class="tabular-nums normal-case">{{ Number(settings.cyber_fox_voice_pitch).toFixed(2) }}</span>
              </label>
              <Input
                type="range"
                min="0.5"
                max="1.8"
                step="0.05"
                v-model="settings.cyber_fox_voice_pitch"
              />
            </div>
          </div>

          <div class="order-2 h-px bg-border" />

          <!-- Unified preview: realm/level explorer + state buttons. Ordered
               first so the "cultivation realm" info leads the panel. Inner
               `order-*`: earned level → realm explorer → animation states. -->
          <div class="order-1 flex flex-col gap-3">
            <!-- Animation-state buttons (drive the live fox pose on the right). -->
            <div class="order-3 space-y-1.5">
              <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">
                {{ t('settings.mascot.previewState') }}
              </label>
              <div class="grid grid-cols-3 gap-2 @[28rem]/panel:grid-cols-6">
                <button
                  v-for="state in CYBER_FOX_STATES"
                  :key="state.id"
                  type="button"
                  class="rounded-md border px-2.5 py-2 text-[11px] font-medium leading-tight transition-colors focus:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                  :class="cyberFoxPreviewState === state.id
                    ? 'border-primary/60 bg-accent text-foreground'
                    : 'border-border/70 bg-background/70 text-muted-foreground hover:border-primary/50 hover:bg-accent/50 hover:text-foreground'"
                  :aria-pressed="cyberFoxPreviewState === state.id"
                  @click="selectPreviewState(state.id)"
                >
                  {{ t(state.labelKey) }}
                </button>
              </div>
            </div>

            <!-- Current earned level — auto-derived from cumulative token usage. -->
            <div class="order-1 rounded-md border p-3" :class="earnedRealm.accentClass">
              <div class="flex items-center justify-between gap-2">
                <span class="text-[11px] font-semibold uppercase tracking-wider">
                  {{ t('settings.mascot.levels.current') }}
                </span>
                <span class="flex items-center gap-1.5 text-[10px] font-medium tabular-nums opacity-80">
                  <MascotStars
                    v-if="earned.stars > 0"
                    :count="earned.stars"
                    :size="11"
                    :label="t('settings.mascot.levels.stars', { count: earned.stars })"
                  />
                  {{ t('settings.mascot.levels.levelNumber', { level: earned.level }) }}
                </span>
              </div>
              <div class="mt-1 text-sm font-semibold">
                {{ t('settings.mascot.levels.levelTitle', {
                  realm: t(earnedRealm.labelKey),
                  tier: earned.tier,
                }) }}
              </div>
              <div class="mt-2 h-1.5 overflow-hidden rounded-full bg-background/40">
                <div
                  class="h-full rounded-full transition-all"
                  :class="earnedRealm.barClass"
                  :style="{ width: `${earned.progress}%` }"
                />
              </div>
              <div class="mt-1 flex items-center justify-between gap-2 text-[10px] opacity-80">
                <span>{{ t('settings.mascot.levels.tokensUsed', { tokens: formatTokenCount(earned.totalTokens) }) }}</span>
                <span>
                  {{ earned.isMax
                    ? t('settings.mascot.levels.maxed')
                    : t('settings.mascot.levels.toNext', { percent: earned.progress }) }}
                </span>
              </div>
              <p class="mt-2 text-[10px] leading-relaxed opacity-70">
                {{ t('settings.mascot.levels.currentHint') }}
              </p>
            </div>

            <div class="order-2 rounded-md border border-border/70 bg-background/70 p-3 space-y-3">
              <div class="flex items-start justify-between gap-3">
                <div class="min-w-0">
                  <div class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">
                    {{ t('settings.mascot.levels.previewTitle') }}
                  </div>
                  <div class="mt-1 flex flex-wrap items-center gap-2">
                    <span class="text-sm font-semibold text-foreground">
                      {{ t('settings.mascot.levels.levelTitle', {
                        realm: t(selectedPetRealm.labelKey),
                        tier: selectedPetTier,
                      }) }}
                    </span>
                    <span class="rounded border border-border/70 bg-muted/50 px-1.5 py-0.5 text-[10px] font-medium text-muted-foreground">
                      {{ t('settings.mascot.levels.levelNumber', { level: selectedPetLevel }) }}
                    </span>
                  </div>
                </div>
                <div class="shrink-0 rounded-md border px-2 py-1 text-[10px] font-medium" :class="selectedPetRealm.accentClass">
                  {{ selectedPetProgress }}%
                </div>
              </div>

              <p class="text-[11px] leading-relaxed text-muted-foreground">
                {{ t('settings.mascot.levels.previewHint') }}
              </p>

              <div class="space-y-1.5">
                <div class="flex items-center justify-between gap-2 text-[10px] font-medium text-muted-foreground">
                  <span>{{ t('settings.mascot.levels.tierProgress') }}</span>
                  <span>{{ t('settings.mascot.levels.breakthrough') }}</span>
                </div>
                <div class="h-1.5 overflow-hidden rounded-full bg-muted">
                  <div
                    class="h-full rounded-full transition-all"
                    :class="selectedPetRealm.barClass"
                    :style="{ width: `${selectedPetProgress}%` }"
                  />
                </div>
              </div>

              <div class="grid grid-cols-5 gap-1.5">
                <button
                  v-for="tier in PET_TIERS"
                  :key="tier"
                  type="button"
                  class="min-h-9 rounded-md border px-1 text-[11px] font-medium transition-colors focus:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                  :class="selectedPetTier === tier
                    ? selectedPetRealm.accentClass
                    : 'border-border/70 bg-muted/30 text-muted-foreground hover:border-primary/40 hover:bg-accent/40 hover:text-foreground'"
                  :aria-pressed="selectedPetTier === tier"
                  @click="selectPetTier(tier)"
                >
                  {{ t('settings.mascot.levels.tierShort', { tier }) }}
                </button>
              </div>

              <div class="grid gap-2 grid-cols-2 @[28rem]/panel:grid-cols-3">
                <button
                  v-for="(realm, index) in PET_REALMS"
                  :key="realm.id"
                  type="button"
                  class="rounded-md border p-2 text-left transition-colors focus:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                  :class="selectedPetRealmId === realm.id
                    ? realm.accentClass
                    : 'border-border/70 bg-muted/20 text-muted-foreground hover:border-primary/40 hover:bg-accent/40 hover:text-foreground'"
                  :aria-pressed="selectedPetRealmId === realm.id"
                  @click="selectPetRealm(realm)"
                >
                  <div class="flex items-center justify-between gap-2">
                    <span class="text-xs font-medium truncate">{{ t(realm.labelKey) }}</span>
                    <span class="text-[10px] tabular-nums opacity-70">{{ petRealmRange(index) }}</span>
                  </div>
                  <div class="mt-2 grid grid-cols-5 gap-1">
                    <span
                      v-for="tier in PET_TIERS"
                      :key="tier"
                      class="h-1 rounded-full"
                      :class="selectedPetRealmId === realm.id && tier <= selectedPetTier
                        ? realm.barClass
                        : 'bg-muted-foreground/20'"
                    />
                  </div>
                </button>
              </div>

              <div class="rounded-md border border-border/60 bg-muted/25 p-2.5">
                <div class="text-[10px] font-medium text-muted-foreground uppercase tracking-wider">
                  {{ t('settings.mascot.levels.visualChange') }}
                </div>
                <p class="mt-1 text-[11px] leading-relaxed text-foreground/80">
                  {{ t(`settings.mascot.levels.changes.tier${selectedPetTier}`) }}
                </p>
              </div>
              </div>
            </div>
            </div>
            <!-- /left column -->

            <!-- RIGHT: live preview (its own sticky column) -->
            <div class="@[44rem]/panel:sticky @[44rem]/panel:top-4">
              <div class="rounded-md border border-border/70 bg-muted/20 p-4">
                <div class="flex min-h-[340px] flex-col items-center justify-end gap-3 pt-20">
                  <div class="relative">
                    <MascotBubble :message="previewBubble" />
                    <CyberFox
                      :state="cyberFoxPreviewState"
                      :size="280"
                      :label="t('settings.mascot.previewLabel')"
                      :evolution-realm="selectedPetRealmId"
                      :evolution-tier="selectedPetTier"
                      :lite="settings.cyber_fox_lite === 'true'"
                      :level-up-at="previewLevelUpAt"
                    />
                  </div>
                  <div
                    class="flex items-center gap-1.5 whitespace-nowrap rounded-md border px-2.5 py-1 text-[11px] font-medium shadow-sm"
                    :class="selectedPetRealm.accentClass"
                  >
                    <span>{{ t(selectedPetRealm.labelKey) }}</span>
                    <span class="opacity-70">·</span>
                    <span>{{ t('settings.mascot.levels.tierShort', { tier: selectedPetTier }) }}</span>
                  </div>
                  <Button variant="outline" size="sm" @click="demoLevelUp">
                    {{ t('settings.mascot.previewBreakthrough') }}
                  </Button>
                </div>
              </div>
            </div>
          </div>
        </Card>

        <!-- Google Account section (Drive + Gmail) -->
        <Card v-show="activeSection === 'google'" body-class="p-4 space-y-4">
          <template #header>
            <HardDrive class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
            <span class="text-xs font-semibold">{{ t('settings.google.title') }}</span>
          </template>

          <p class="text-[11px] text-muted-foreground leading-relaxed">
            {{ t('settings.google.intro') }}
          </p>

          <Banner :icon="ShieldAlert" class="leading-relaxed">
            <span class="text-muted-foreground">
              {{ t('settings.google.credsWarning') }}
            </span>
          </Banner>

          <!-- Connected accounts list -->
          <div v-if="googleAccounts.length" class="space-y-2">
            <div
              v-for="acc in googleAccounts"
              :key="acc.id"
              class="border border-border rounded-md p-3 space-y-2"
            >
              <template v-if="googleEditing !== acc.id">
                <div class="flex items-center justify-between gap-2">
                  <div class="min-w-0">
                    <div class="text-sm font-medium truncate flex items-center gap-1.5">
                      <CheckCircle2 class="h-3.5 w-3.5 text-success" :stroke-width="1.75" />
                      {{ acc.label }}
                      <span v-if="acc.is_default" class="text-[10px] font-medium text-primary border border-primary/40 rounded px-1">{{ t('settings.google.default') }}</span>
                    </div>
                    <div class="text-[11px] text-muted-foreground truncate">{{ acc.email || t('settings.google.driveGmail') }}</div>
                  </div>
                  <div class="flex items-center gap-1 shrink-0">
                    <Button
                      variant="outline"
                      size="xs"
                      :disabled="googleBusyAccount === acc.id"
                      @click="handleValidateGoogle(acc.id)"
                    >
                      {{ googleBusyAccount === acc.id ? '…' : t('settings.google.validate') }}
                    </Button>
                    <Button
                      v-if="googleLoginNeeded[acc.id] || googleValidations[acc.id]?.missing_scopes?.length"
                      variant="outline"
                      size="xs"
                      :disabled="googleBusyAccount === acc.id"
                      @click="handleGoogleReauth(acc.id)"
                    >
                      <LogIn class="h-3 w-3" :stroke-width="1.75" />
                      {{ t('settings.google.login') }}
                    </Button>
                    <Button v-if="!acc.is_default" size="icon-sm" variant="ghost" :title="t('settings.google.setAsDefault')" :aria-label="t('settings.google.setAsDefault')" @click="makeGoogleDefault(acc)">
                      <Star class="h-3.5 w-3.5" :stroke-width="1.75" />
                    </Button>
                    <Button size="icon-sm" variant="ghost" :title="t('settings.google.rename')" :aria-label="t('settings.google.rename')" @click="googleEditing = acc.id; googleEditLabel = acc.label">
                      <Pencil class="h-3.5 w-3.5" :stroke-width="1.75" />
                    </Button>
                    <Button size="icon-sm" variant="destructive-ghost" :title="t('common.remove')" :aria-label="t('common.remove')" @click="removeGoogleAccount(acc)">
                      <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
                    </Button>
                  </div>
                </div>
                <Banner
                  v-if="googleValidations[acc.id] && !googleValidations[acc.id].missing_scopes?.length"
                  tone="success"
                >
                  <div class="font-medium text-success">{{ t('settings.google.valid') }}</div>
                  <p v-if="googleValidations[acc.id].email" class="text-muted-foreground mt-1 truncate">
                    {{ googleValidations[acc.id].email }}
                  </p>
                </Banner>
                <Banner
                  v-else-if="googleValidations[acc.id]?.missing_scopes?.length"
                  tone="warning"
                >
                  <span>{{ t('settings.google.missingScopes', { scopes: googleValidations[acc.id].missing_scopes.map(scopeLabel).join(', ') }) }}</span>
                </Banner>
                <Banner
                  v-if="googleLoginNeeded[acc.id]"
                  tone="warning"
                >
                  <span>{{ googleBusyAccount === acc.id ? t('settings.google.loggingIn') : t('settings.google.loginExpired') }}</span>
                </Banner>
                <p v-if="googleAccountError[acc.id]" class="text-[11px] text-destructive">{{ googleAccountError[acc.id] }}</p>
              </template>
              <template v-else>
                <div class="flex items-center gap-2">
                  <Input v-model="googleEditLabel" size="sm" class="flex-1" @keyup.enter="saveGoogleRename(acc)" />
                  <Button size="sm" @click="saveGoogleRename(acc)">{{ t('common.save') }}</Button>
                  <Button size="sm" variant="ghost" @click="googleEditing = null">{{ t('common.cancel') }}</Button>
                </div>
              </template>
            </div>
          </div>

          <!-- Add account -->
          <div class="border border-border/60 rounded-md p-3 space-y-2.5">
            <div class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">
              {{ googleAccounts.length ? t('settings.google.addAnother') : t('settings.google.connectAccount') }}
            </div>

            <div v-if="googleHasClient && !showGoogleClientForm" class="text-[11px] text-muted-foreground flex items-center gap-1.5">
              <CheckCircle2 class="h-3.5 w-3.5 text-success" :stroke-width="1.75" />
              {{ t('settings.google.credsSaved') }}
            </div>

            <!-- Credential form (first time, or when changing creds) -->
            <template v-if="!googleHasClient || showGoogleClientForm">
              <div class="space-y-1.5">
                <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.google.clientId') }}</label>
                <Input v-model="googleClientId" size="sm" placeholder="xxxxx.apps.googleusercontent.com" />
              </div>
              <div class="space-y-1.5">
                <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.google.clientSecret') }}</label>
                <Input v-model="googleClientSecret" type="password" size="sm" placeholder="GOCSPX-…" />
              </div>
            </template>

            <div class="space-y-1.5">
              <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.google.accountLabel') }}</label>
              <Input v-model="googleNewLabel" size="sm" :placeholder="t('settings.google.labelPlaceholder')" @keyup.enter="addGoogleAccount" />
            </div>

            <div v-if="googleError" class="text-[11px] text-destructive flex items-start gap-1.5">
              <AlertTriangle class="h-3.5 w-3.5 shrink-0 mt-0.5" :stroke-width="1.75" />
              <span>{{ googleError }}</span>
            </div>

            <div class="flex items-center gap-2 flex-wrap">
              <Button size="sm" :disabled="googleAdding" @click="addGoogleAccount">
                <Loader2 v-if="googleAdding" class="h-3.5 w-3.5 animate-spin" :stroke-width="1.75" />
                <Plus v-else class="h-3.5 w-3.5" :stroke-width="1.75" />
                {{ googleAdding ? t('settings.google.waitingForGoogle') : t('settings.google.addAccount') }}
              </Button>
              <Button v-if="googleHasClient && !showGoogleClientForm" size="sm" variant="ghost" :disabled="googleAdding" @click="showGoogleClientForm = true">
                <Pencil class="h-3.5 w-3.5" :stroke-width="1.75" /> {{ t('settings.google.changeCredentials') }}
              </Button>
              <Button v-if="googleHasClient && showGoogleClientForm" size="sm" variant="ghost" :disabled="googleAdding" @click="showGoogleClientForm = false">
                {{ t('common.cancel') }}
              </Button>
              <Button v-if="googleHasClient" size="sm" variant="ghost" :disabled="googleAdding" @click="forgetGoogleClient">
                <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" /> {{ t('settings.google.forgetSaved') }}
              </Button>
            </div>
          </div>

          <div class="rounded-md border border-border/60 bg-muted/30 p-3 space-y-2">
            <div class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.google.availableTools') }}</div>
            <div class="grid grid-cols-2 gap-x-4 gap-y-1 text-[11px] text-muted-foreground">
              <span>📁 drive_list / search / read / download</span>
              <span>✏️ drive_create / upload / update / rename / move</span>
              <span>🗑️ drive_delete (permanent) · share / permissions</span>
              <span>📊 sheets_info / read / update / append</span>
              <span>📧 mail_list_messages / search / read_message / read_thread</span>
              <span>📎 mail_list_attachments / download_attachment(s)</span>
              <span>✉️ mail_send / create_draft / reply</span>
              <span>🏷️ mail_modify_labels / mark / trash / delete</span>
              <span>📅 cal_list_calendars / list_events / search_events</span>
              <span>🕒 cal_freebusy / get_event / respond_event</span>
              <span>🗓️ cal_create_event / update_event / delete_event</span>
            </div>
          </div>
        </Card>

        <!-- GitHub Accounts section -->
        <Card v-show="activeSection === 'github'" body-class="p-4 space-y-4">
          <template #header>
            <Github class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
            <span class="text-xs font-semibold">{{ t('settings.github.title') }}</span>
          </template>
            <p class="text-[11px] text-muted-foreground leading-relaxed">
              {{ t('settings.github.intro') }}
            </p>

            <Banner :icon="ShieldAlert" class="leading-relaxed">
              <span class="text-muted-foreground">
                {{ t('settings.github.isolationWarning') }}
              </span>
            </Banner>

            <!-- Account list -->
            <div v-if="ghStore.accounts.length" class="space-y-2">
              <div
                v-for="acc in ghStore.accounts"
                :key="acc.id"
                class="border border-border rounded-md p-3 space-y-2"
              >
                <!-- View mode -->
                <template v-if="editing !== acc.id">
                  <div class="flex items-center justify-between gap-2">
                    <div class="min-w-0">
                      <div class="text-sm font-medium truncate">{{ acc.label }}</div>
                      <div class="text-[11px] text-muted-foreground truncate">
                        <span v-if="acc.username">@{{ acc.username }}</span>
                        <span v-else>{{ t('settings.github.notValidated') }}</span>
                        <span v-if="acc.scopes.length" class="ml-1">· {{ acc.scopes.join(', ') }}</span>
                      </div>
                    </div>
                    <div class="flex items-center gap-1 shrink-0">
                      <Button
                        variant="outline"
                        size="xs"
                        :disabled="busyAccount === acc.id"
                        @click="handleValidate(acc.id)"
                      >
                        {{ busyAccount === acc.id ? '…' : t('settings.github.validate') }}
                      </Button>
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        :title="t('common.edit')"
                        :aria-label="t('common.edit')"
                        @click="startEdit(acc.id, acc.label)"
                      >
                        <Pencil class="h-3.5 w-3.5" :stroke-width="1.75" />
                      </Button>
                      <Button
                        variant="destructive-ghost"
                        size="icon-sm"
                        :title="t('common.delete')"
                        :aria-label="t('common.delete')"
                        @click="handleDeleteAccount(acc.id)"
                      >
                        <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
                      </Button>
                    </div>
                  </div>
                  <Banner
                    v-if="validations[acc.id]"
                    tone="success"
                  >
                    <div class="font-medium text-success">{{ t('settings.github.valid') }}</div>
                    <p v-if="validations[acc.id].username" class="text-muted-foreground mt-1 truncate">@{{ validations[acc.id].username }}</p>
                    <p v-if="!validations[acc.id].has_repo_scope" class="text-warning mt-1 flex items-center gap-1">
                      <AlertTriangle class="h-3 w-3" :stroke-width="1.75" />
                      {{ t('settings.github.missingRepoScope') }}
                    </p>
                  </Banner>
                  <GithubAccountBoards :account-id="acc.id" />
                </template>

                <!-- Edit mode -->
                <template v-else>
                  <Input
                    v-model="editLabel[acc.id]"
                    size="sm"
                    :placeholder="t('settings.aws.labelPlaceholder')"
                  />
                  <Input
                    v-model="editPat[acc.id]"
                    type="password"
                    size="sm"
                    :placeholder="t('settings.github.patPlaceholder')"
                    class="font-mono"
                  />
                  <div class="flex items-center gap-2">
                    <Button
                      :disabled="!editLabel[acc.id]?.trim() || busyAccount === acc.id"
                      @click="handleSaveEdit(acc.id)"
                    >
                      {{ busyAccount === acc.id ? t('settings.github.saving') : t('common.save') }}
                    </Button>
                    <Button
                      variant="outline"
                      @click="editing = null"
                    >
                      {{ t('common.cancel') }}
                    </Button>
                  </div>
                </template>

                <p v-if="accountError[acc.id]" class="text-[11px] text-destructive">{{ accountError[acc.id] }}</p>
              </div>
            </div>

            <!-- Add account -->
            <div class="border-t border-border/60 pt-3 space-y-2">
              <div class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.github.addAccount') }}</div>
              <Input
                v-model="newLabel"
                size="sm"
                :placeholder="t('settings.github.labelPlaceholder')"
              />
              <div class="flex gap-2">
                <Input
                  v-model="newPat"
                  type="password"
                  size="sm"
                  placeholder="ghp_…"
                  class="flex-1 font-mono"
                  @keyup.enter="handleAddAccount"
                />
                <Button
                  :disabled="!newLabel.trim() || !newPat.trim() || adding"
                  @click="handleAddAccount"
                >
                  <Plus class="h-3.5 w-3.5" :stroke-width="2" />
                  {{ adding ? t('settings.github.adding') : t('common.add') }}
                </Button>
              </div>
              <p v-if="addError" class="text-[11px] text-destructive">{{ addError }}</p>
            </div>
        </Card>

        <!-- GitLab Accounts section -->
        <Card v-show="activeSection === 'gitlab'" body-class="p-4 space-y-4">
          <template #header>
            <Gitlab class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
            <span class="text-xs font-semibold">{{ t('settings.gitlab.title') }}</span>
          </template>
            <p class="text-[11px] text-muted-foreground leading-relaxed">
              {{ t('settings.gitlab.intro') }}
            </p>

            <Banner :icon="ShieldAlert" class="leading-relaxed">
              <span class="text-muted-foreground">
                {{ t('settings.gitlab.isolationWarning') }}
              </span>
            </Banner>

            <!-- Account list -->
            <div v-if="glStore.accounts.length" class="space-y-2">
              <div
                v-for="acc in glStore.accounts"
                :key="acc.id"
                class="border border-border rounded-md p-3 space-y-2"
              >
                <!-- View mode -->
                <template v-if="glEditing !== acc.id">
                  <div class="flex items-center justify-between gap-2">
                    <div class="min-w-0">
                      <div class="text-sm font-medium truncate">{{ acc.label }}</div>
                      <div class="text-[11px] text-muted-foreground truncate">
                        <span v-if="acc.username">@{{ acc.username }}</span>
                        <span v-else>{{ t('settings.gitlab.notValidated') }}</span>
                        <span v-if="acc.host" class="ml-1">· {{ acc.host }}</span>
                        <span v-if="acc.email" class="ml-1">· {{ acc.email }}</span>
                      </div>
                    </div>
                    <div class="flex items-center gap-1 shrink-0">
                      <Button
                        variant="outline"
                        size="xs"
                        :disabled="glBusyAccount === acc.id"
                        @click="handleValidateGitlab(acc.id)"
                      >
                        {{ glBusyAccount === acc.id ? '…' : t('settings.gitlab.validate') }}
                      </Button>
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        :title="t('common.edit')"
                        :aria-label="t('common.edit')"
                        @click="startGitlabEdit(acc.id, acc.label, acc.host, acc.email)"
                      >
                        <Pencil class="h-3.5 w-3.5" :stroke-width="1.75" />
                      </Button>
                      <Button
                        variant="destructive-ghost"
                        size="icon-sm"
                        :title="t('common.delete')"
                        :aria-label="t('common.delete')"
                        @click="handleDeleteGitlabAccount(acc.id)"
                      >
                        <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
                      </Button>
                    </div>
                  </div>
                  <Banner
                    v-if="glValidations[acc.id]"
                    tone="success"
                  >
                    <div class="font-medium text-success">{{ t('settings.gitlab.valid') }}</div>
                    <p v-if="glValidations[acc.id].username || glValidations[acc.id].email" class="text-muted-foreground mt-1 truncate">
                      <template v-if="glValidations[acc.id].username">@{{ glValidations[acc.id].username }}</template>
                      <template v-if="glValidations[acc.id].email"> · {{ glValidations[acc.id].email }}</template>
                    </p>
                  </Banner>
                </template>

                <!-- Edit mode -->
                <template v-else>
                  <Input
                    v-model="glEditLabel[acc.id]"
                    size="sm"
                    :placeholder="t('settings.aws.labelPlaceholder')"
                  />
                  <Input
                    v-model="glEditHost[acc.id]"
                    size="sm"
                    placeholder="https://gitlab.com"
                  />
                  <Input
                    v-model="glEditEmail[acc.id]"
                    size="sm"
                    :placeholder="t('settings.gitlab.commitEmailPlaceholder')"
                  />
                  <Input
                    v-model="glEditPat[acc.id]"
                    type="password"
                    size="sm"
                    :placeholder="t('settings.gitlab.patPlaceholder')"
                    class="font-mono"
                  />
                  <div class="flex items-center gap-2">
                    <Button
                      :disabled="!glEditLabel[acc.id]?.trim() || glBusyAccount === acc.id"
                      @click="handleSaveGitlabEdit(acc.id)"
                    >
                      {{ glBusyAccount === acc.id ? t('settings.gitlab.saving') : t('common.save') }}
                    </Button>
                    <Button
                      variant="outline"
                      @click="glEditing = null"
                    >
                      {{ t('common.cancel') }}
                    </Button>
                  </div>
                </template>

                <p v-if="glAccountError[acc.id]" class="text-[11px] text-destructive">{{ glAccountError[acc.id] }}</p>
              </div>
            </div>

            <!-- Add account -->
            <div class="border-t border-border/60 pt-3 space-y-2">
              <div class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.gitlab.addAccount') }}</div>
              <Input
                v-model="glNewLabel"
                size="sm"
                :placeholder="t('settings.gitlab.labelPlaceholder')"
              />
              <Input
                v-model="glNewHost"
                size="sm"
                placeholder="https://gitlab.com"
              />
              <Input
                v-model="glNewEmail"
                size="sm"
                :placeholder="t('settings.gitlab.commitEmailPlaceholder')"
              />
              <div class="flex gap-2">
                <Input
                  v-model="glNewPat"
                  type="password"
                  size="sm"
                  placeholder="glpat-…"
                  class="flex-1 font-mono"
                  @keyup.enter="handleAddGitlabAccount"
                />
                <Button
                  :disabled="!glNewLabel.trim() || !glNewPat.trim() || glAdding"
                  @click="handleAddGitlabAccount"
                >
                  <Plus class="h-3.5 w-3.5" :stroke-width="2" />
                  {{ glAdding ? t('settings.gitlab.adding') : t('common.add') }}
                </Button>
              </div>
              <p v-if="glAddError" class="text-[11px] text-destructive">{{ glAddError }}</p>
            </div>
        </Card>

        <!-- AWS Accounts section -->
        <Card v-show="activeSection === 'aws'" body-class="p-4 space-y-4">
          <template #header>
            <Cloud class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
            <span class="text-xs font-semibold">{{ t('settings.aws.title') }}</span>
          </template>
            <p class="text-[11px] text-muted-foreground leading-relaxed">
              {{ t('settings.aws.intro') }}
            </p>

            <Banner :icon="ShieldAlert" class="leading-relaxed">
              <span class="text-muted-foreground">
                {{ t('settings.aws.isolationWarning') }}
              </span>
            </Banner>

            <!-- Account list -->
            <div v-if="awsStore.accounts.length" class="space-y-2">
              <div
                v-for="acc in awsStore.accounts"
                :key="acc.id"
                class="border border-border rounded-md p-3 space-y-2"
              >
                <template v-if="awsEditing !== acc.id">
                  <div class="flex items-center justify-between gap-2">
                    <div class="min-w-0">
                      <div class="text-sm font-medium truncate">{{ acc.label }}</div>
                      <div class="text-[11px] text-muted-foreground truncate">
                        <span v-if="acc.profile_name" class="font-mono">{{ acc.profile_name }}</span>
                        <span> · {{ acc.region }}</span>
                        <span v-if="acc.account_id"> · {{ acc.account_id }}</span>
                      </div>
                    </div>
                    <div class="flex items-center gap-1 shrink-0">
                      <Button
                        variant="outline"
                        size="xs"
                        :disabled="awsBusyAccount === acc.id"
                        @click="handleValidateAws(acc.id)"
                      >
                        {{ awsBusyAccount === acc.id ? '…' : t('settings.aws.validate') }}
                      </Button>
                      <Button
                        v-if="awsCanSsoLogin(acc)"
                        variant="outline"
                        size="xs"
                        :disabled="awsBusyAccount === acc.id"
                        @click="handleAwsSsoLogin(acc.id)"
                      >
                        <LogIn class="h-3 w-3" :stroke-width="1.75" />
                        {{ t('settings.aws.ssoLogin') }}
                      </Button>
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        :title="t('common.edit')"
                        :aria-label="t('common.edit')"
                        @click="startAwsEdit(acc)"
                      >
                        <Pencil class="h-3.5 w-3.5" :stroke-width="1.75" />
                      </Button>
                      <Button
                        variant="destructive-ghost"
                        size="icon-sm"
                        :title="t('common.delete')"
                        :aria-label="t('common.delete')"
                        @click="handleDeleteAwsAccount(acc.id)"
                      >
                        <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
                      </Button>
                    </div>
                  </div>
                  <Banner
                    v-if="awsValidations[acc.id]"
                    tone="success"
                  >
                    <div class="font-medium text-success">{{ t('settings.aws.valid') }}</div>
                    <p v-if="awsValidations[acc.id].account_id" class="text-muted-foreground mt-1 truncate">{{ awsValidations[acc.id].account_id }}</p>
                    <p class="text-muted-foreground mt-1 truncate">{{ awsValidations[acc.id].arn }}</p>
                  </Banner>
                  <Banner
                    v-if="awsSsoLoginNeeded[acc.id] || awsSsoLoggingIn === acc.id"
                    tone="warning"
                  >
                    <span>{{ awsSsoLoggingIn === acc.id ? t('settings.aws.ssoLoggingIn') : t('settings.aws.ssoExpired') }}</span>
                  </Banner>
                </template>

                <template v-else>
                  <AwsProfilePicker
                    v-model="awsEditProfileName[acc.id]"
                    @picked="onAwsEditProfilePicked(acc.id, $event)"
                  />
                  <Input v-model="awsEditLabel[acc.id]" size="sm" :placeholder="t('settings.aws.labelPlaceholder')" />
                  <Input v-model="awsEditRegion[acc.id]" size="sm" :placeholder="t('settings.aws.regionPlaceholder')" class="font-mono" />
                  <Input v-model="awsEditTags[acc.id]" size="sm" :placeholder="t('settings.aws.tagsPlaceholder')" />
                  <div class="flex items-center gap-2">
                    <Button
                      :disabled="!awsEditLabel[acc.id]?.trim() || awsBusyAccount === acc.id"
                      @click="handleSaveAwsEdit(acc.id)"
                    >
                      {{ awsBusyAccount === acc.id ? t('settings.aws.saving') : t('common.save') }}
                    </Button>
                    <Button variant="outline" @click="awsEditing = null">{{ t('common.cancel') }}</Button>
                  </div>
                </template>

                <p v-if="awsAccountError[acc.id]" class="text-[11px] text-destructive">{{ awsAccountError[acc.id] }}</p>
              </div>
            </div>

            <!-- Add account: one-click from the local ~/.aws profiles -->
            <div class="border-t border-border/60 pt-3 space-y-2">
              <div class="flex items-center justify-between">
                <div class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.aws.addFromProfile') }}</div>
                <Button variant="ghost" size="icon-sm" :title="t('common.refresh')" :aria-label="t('common.refresh')" :disabled="awsProfilesLoading" @click="loadAwsProfiles">
                  <RefreshCw class="h-3.5 w-3.5" :class="{ 'animate-spin': awsProfilesLoading }" :stroke-width="1.75" />
                </Button>
              </div>
              <p v-if="awsProfilesLoading" class="text-[11px] text-muted-foreground">{{ t('common.loading') }}</p>
              <p v-else-if="!addableAwsProfiles.length" class="text-[11px] text-muted-foreground">{{ t('settings.aws.profileAllAdded') }}</p>
              <div
                v-for="p in addableAwsProfiles"
                :key="p.name"
                class="flex items-center justify-between gap-2 border border-border rounded-md p-2"
              >
                <div class="min-w-0">
                  <div class="text-sm font-medium truncate font-mono">{{ p.name }}</div>
                  <div class="text-[11px] text-muted-foreground truncate">{{ awsProfileCaption(p) }}</div>
                </div>
                <Button
                  v-if="awsSsoLoginProfile === p.name"
                  size="xs"
                  variant="outline"
                  :disabled="awsAddingProfile === p.name"
                  @click="handleQuickAddSsoLogin(p)"
                >
                  <LogIn class="h-3 w-3" :stroke-width="1.75" />
                  {{ awsAddingProfile === p.name ? t('settings.aws.ssoLoggingIn') : t('settings.aws.ssoLogin') }}
                </Button>
                <Button
                  v-else
                  size="xs"
                  :disabled="awsAddingProfile === p.name"
                  @click="handleQuickAddProfile(p)"
                >
                  <Plus class="h-3 w-3" :stroke-width="2" />
                  {{ awsAddingProfile === p.name ? t('settings.aws.adding') : t('common.add') }}
                </Button>
              </div>
              <p v-if="awsAddError" class="text-[11px] text-destructive">{{ awsAddError }}</p>
            </div>
        </Card>

        <!-- Azure Accounts section -->
        <AzureAccountsSettings v-show="activeSection === 'azure'" />

        <!-- Claude Accounts section -->
        <Card v-show="activeSection === 'claude'" body-class="p-4 space-y-4">
          <template #header>
            <UserCircle class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
            <span class="text-xs font-semibold">{{ t('settings.claude.title') }}</span>
          </template>
            <p class="text-[11px] text-muted-foreground leading-relaxed">
              {{ t('settings.claude.intro') }}
            </p>

            <Banner :icon="ShieldAlert" class="leading-relaxed">
              <span class="text-muted-foreground">
                {{ t('settings.claude.securityNote') }}
              </span>
            </Banner>

            <!-- Account list -->
            <div v-if="claudeStore.accounts.length" class="space-y-2">
              <div
                v-for="acc in claudeStore.accounts"
                :key="acc.id"
                class="border border-border rounded-md p-3 space-y-2"
              >
                <template v-if="claudeEditing !== acc.id">
                  <div class="flex items-center justify-between gap-2">
                    <div class="min-w-0">
                      <div class="flex items-center gap-1.5">
                        <span class="text-sm font-medium truncate">{{ acc.label }}</span>
                        <span
                          v-if="acc.is_default"
                          class="inline-flex items-center gap-0.5 text-[10px] text-primary font-medium"
                        >
                          <Star class="h-2.5 w-2.5" :stroke-width="2" fill="currentColor" />
                          {{ t('settings.claude.default') }}
                        </span>
                      </div>
                      <div class="text-[11px] truncate" :class="claudeStatusTone(acc.status)">
                        {{ t(`settings.claude.status.${acc.status}`) }}
                        <span v-if="claudeLoginWaiting[acc.id]" class="text-muted-foreground"> · {{ t('settings.claude.waitingLogin') }}</span>
                        <span v-if="acc.email" class="text-muted-foreground"> · {{ acc.email }}</span>
                        <span v-else-if="acc.auth_method" class="text-muted-foreground"> · {{ acc.auth_method }}</span>
                        <span
                          v-if="claudeStore.budgets[acc.id]?.source === 'plan'"
                          class="text-muted-foreground"
                          :class="{
                            'text-warning': claudeStore.budgets[acc.id]?.is_warning,
                            'text-destructive': claudeStore.budgets[acc.id]?.is_over,
                          }"
                        >
                          · {{ t('settings.claude.usagePercent', {
                            percent: claudeStore.budgets[acc.id].percent,
                            period: t(`settings.claude.period.${claudeStore.budgets[acc.id].period}`),
                          }) }}
                        </span>
                      </div>
                    </div>
                    <div class="flex items-center gap-1 shrink-0">
                      <Button
                        variant="outline"
                        size="xs"
                        :disabled="claudeBusyAccount === acc.id"
                        @click="handleValidateClaude(acc.id)"
                      >
                        {{ claudeBusyAccount === acc.id ? '…' : t('settings.claude.validate') }}
                      </Button>
                      <Button
                        v-if="claudeLoginWaiting[acc.id]"
                        variant="outline"
                        size="xs"
                        @click="handleCancelClaudeLogin(acc.id)"
                      >
                        {{ t('common.cancel') }}
                      </Button>
                      <Button
                        v-else-if="acc.status !== 'ready'"
                        variant="outline"
                        size="xs"
                        @click="handleClaudeLogin(acc.id)"
                      >
                        <LogIn class="h-3 w-3" :stroke-width="1.75" />
                        {{ t('settings.claude.login') }}
                      </Button>
                      <Button
                        v-if="!acc.is_default"
                        variant="ghost"
                        size="icon-sm"
                        :title="t('settings.claude.setDefault')"
                        :aria-label="t('settings.claude.setDefault')"
                        @click="handleSetDefaultClaude(acc.id)"
                      >
                        <Star class="h-3.5 w-3.5" :stroke-width="1.75" />
                      </Button>
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        :title="t('common.edit')"
                        :aria-label="t('common.edit')"
                        @click="startClaudeEdit(acc)"
                      >
                        <Pencil class="h-3.5 w-3.5" :stroke-width="1.75" />
                      </Button>
                      <Button
                        variant="destructive-ghost"
                        size="icon-sm"
                        :title="t('common.delete')"
                        :aria-label="t('common.delete')"
                        @click="handleDeleteClaudeAccount(acc.id)"
                      >
                        <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
                      </Button>
                    </div>
                  </div>
                  <div
                    v-if="claudeLoginWaiting[acc.id]"
                    class="p-2 bg-muted/40 border border-border rounded-md text-[11px] space-y-1.5"
                  >
                    <p class="text-muted-foreground">{{ t('settings.claude.loginWaitingHint') }}</p>
                    <template v-if="claudeLoginUrl[acc.id]">
                      <button
                        type="button"
                        class="text-primary hover:underline"
                        @click="openClaudeLoginUrl(acc.id)"
                      >
                        {{ t('settings.claude.loginManualLink') }}
                      </button>
                      <div class="flex items-center gap-1.5">
                        <Input
                          v-model="claudeLoginCode[acc.id]"
                          size="sm"
                          class="flex-1"
                          :placeholder="t('settings.claude.loginCodePlaceholder')"
                          @keyup.enter="handleSubmitClaudeCode(acc.id)"
                        />
                        <Button
                          variant="outline"
                          size="sm"
                          :disabled="!claudeLoginCode[acc.id]?.trim()"
                          @click="handleSubmitClaudeCode(acc.id)"
                        >
                          {{ t('settings.claude.loginSubmitCode') }}
                        </Button>
                      </div>
                    </template>
                  </div>
                  <Banner
                    v-else-if="claudeValidations[acc.id]?.logged_in"
                    tone="success"
                  >
                    <div class="font-medium text-success">{{ t('settings.claude.validReady') }}</div>
                    <p v-if="claudeValidations[acc.id].email" class="text-muted-foreground mt-1 truncate">
                      {{ claudeValidations[acc.id].email }}
                    </p>
                  </Banner>
                  <Banner
                    v-else-if="claudeValidations[acc.id]"
                    tone="warning"
                  >
                    <span>{{ t('settings.claude.validNeedsLogin') }}</span>
                  </Banner>
                </template>

                <template v-else>
                  <Input
                    v-model="claudeEditLabel[acc.id]"
                    size="sm"
                    :placeholder="t('settings.claude.labelPlaceholder')"
                    @keyup.enter="handleSaveClaudeEdit(acc.id)"
                  />
                  <div class="flex items-center gap-2">
                    <Button
                      :disabled="!claudeEditLabel[acc.id]?.trim() || claudeBusyAccount === acc.id"
                      @click="handleSaveClaudeEdit(acc.id)"
                    >
                      {{ claudeBusyAccount === acc.id ? t('settings.aws.saving') : t('common.save') }}
                    </Button>
                    <Button variant="outline" @click="claudeEditing = null">{{ t('common.cancel') }}</Button>
                  </div>
                </template>

                <p v-if="claudeAccountError[acc.id]" class="text-[11px] text-destructive">{{ claudeAccountError[acc.id] }}</p>
              </div>
            </div>

            <!-- Auto-balance default across accounts -->
            <div v-if="claudeStore.accounts.length > 1" class="border-t border-border/60 pt-3 space-y-3">
              <div class="flex items-start justify-between gap-3">
                <div class="min-w-0">
                  <div class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.claude.balance.title') }}</div>
                  <p class="text-[11px] text-muted-foreground leading-relaxed mt-0.5">{{ t('settings.claude.balance.hint') }}</p>
                </div>
                <ToggleSwitch
                  size="md"
                  :checked="settings.claude_auto_balance !== 'false'"
                  :label="t('settings.claude.balance.title')"
                  @toggle="settings.claude_auto_balance = settings.claude_auto_balance === 'false' ? 'true' : 'false'"
                />
              </div>

              <div v-if="settings.claude_auto_balance !== 'false'" class="grid grid-cols-2 gap-3">
                <div class="space-y-1">
                  <label class="text-[11px] text-muted-foreground">{{ t('settings.claude.balance.cooldown') }}</label>
                  <Input v-model="settings.claude_auto_balance_min_swap_minutes" type="number" min="0" max="1440" placeholder="10" />
                </div>
                <div class="space-y-1">
                  <label class="text-[11px] text-muted-foreground">{{ t('settings.claude.balance.threshold') }}</label>
                  <Input v-model="settings.claude_auto_balance_swap_threshold_pct" type="number" min="0" max="100" placeholder="10" />
                </div>
              </div>

              <Banner v-if="showBalanceSuggestion" tone="info" :icon="ArrowRightLeft">
                {{ t('settings.claude.balance.suggest', { account: balanceRecommendedLabel }) }}
                <template v-if="settings.claude_auto_balance === 'false'" #actions>
                  <Button
                    size="xs"
                    variant="outline"
                    @click="handleSetDefaultClaude(claudeStore.balance!.recommended_id!)"
                  >
                    {{ t('settings.claude.setDefault') }}
                  </Button>
                </template>
              </Banner>
            </div>

            <!-- Add account -->
            <div class="border-t border-border/60 pt-3 space-y-2">
              <div class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.claude.addAccount') }}</div>
              <p class="text-[11px] text-muted-foreground leading-relaxed">{{ t('settings.claude.addHint') }}</p>
              <Input
                v-model="claudeNewLabel"
                size="sm"
                :placeholder="t('settings.claude.labelPlaceholder')"
                @keyup.enter="handleAddClaudeAccount"
              />
              <div class="flex justify-end">
                <Button
                  :disabled="!claudeNewLabel.trim() || claudeAdding"
                  @click="handleAddClaudeAccount"
                >
                  <Plus class="h-3.5 w-3.5" :stroke-width="2" />
                  {{ claudeAdding ? t('settings.aws.adding') : t('common.add') }}
                </Button>
              </div>
              <p v-if="claudeAddError" class="text-[11px] text-destructive">{{ claudeAddError }}</p>
            </div>
        </Card>

        <!-- Engine Paths section -->
        <Card v-show="activeSection === 'engine'" body-class="p-4 space-y-4">
          <template #header>
            <Cpu class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
            <span class="text-xs font-semibold">{{ t('settings.engine.title') }}</span>
          </template>
            <div class="space-y-1.5">
              <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.engine.claudePath') }}</label>
              <Input
                v-model="settings.claude_path"
                size="sm"
                placeholder="/usr/local/bin/claude"
                class="font-mono"
              />
            </div>
            <div class="space-y-1.5">
              <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.engine.codexPath') }}</label>
              <Input
                v-model="settings.codex_path"
                size="sm"
                placeholder="/usr/local/bin/codex"
                class="font-mono"
              />
            </div>
            <div class="space-y-1.5">
              <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">
                {{ t('settings.engine.extraArgs') }}
                <span class="normal-case font-normal text-muted-foreground ml-1">{{ t('settings.engine.extraArgsHint') }}</span>
              </label>
              <Input
                v-model="settings.extra_args"
                size="sm"
                placeholder="--no-cache"
                class="font-mono"
              />
            </div>
        </Card>

        <!-- AI & Models section — run defaults + translation, grouped together -->
        <Card v-show="activeSection === 'ai'" body-class="p-4 space-y-5">
          <template #header>
            <Sparkles class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
            <span class="text-xs font-semibold">{{ t('settings.ai.title') }}</span>
          </template>

            <!-- Group 1: run defaults -->
            <div class="space-y-4">
              <div class="flex items-center gap-1.5 text-muted-foreground">
                <Cpu class="h-3 w-3" :stroke-width="1.75" />
                <span class="text-[11px] font-semibold uppercase tracking-wider">{{ t('settings.ai.runDefaults') }}</span>
              </div>
              <div class="space-y-1.5">
                <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.ai.defaultEngine') }}</label>
                <AppSelect
                  size="sm"
                  v-model="settings.default_engine"
                  :options="[
                    { value: 'claude', label: 'claude' },
                    { value: 'codex', label: 'codex' },
                  ]"
                />
              </div>
              <div class="space-y-1.5">
                <div class="flex items-center justify-between">
                  <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.ai.defaultClaudeModel') }}</label>
                  <button
                    class="inline-flex items-center gap-1 text-[10px] text-muted-foreground hover:text-foreground transition-colors cursor-pointer disabled:opacity-50"
                    :disabled="modelCatalog.validating"
                    :title="t('settings.ai.validateModelsTitle')"
                    @click="modelCatalog.validateClaude()"
                  >
                    <component :is="modelCatalog.validating ? Loader2 : BadgeCheck" class="h-3 w-3" :class="{ 'animate-spin': modelCatalog.validating }" :stroke-width="1.75" />
                    {{ modelCatalog.validating ? t('settings.ai.validating') : t('settings.ai.validate') }}
                  </button>
                </div>
                <AppSelect size="sm" v-model="settings.claude_model" :options="claudeModelOptions" />
                <p v-if="modelCatalog.validationError" class="text-[11px] text-warning">{{ t('settings.ai.validateError') }}</p>
                <p v-else-if="modelCatalog.validating" class="text-[11px] text-muted-foreground">{{ t('settings.ai.validateRunning') }}</p>
                <p v-else-if="modelCatalog.unsupportedModels.length" class="text-[11px] text-warning">{{ t('settings.ai.validateSomeFailed', { models: modelCatalog.unsupportedModels.join(', '), when: fmtRefreshed(modelCatalog.validationCheckedAt) }) }}</p>
                <p v-else-if="modelCatalog.validationCheckedAt" class="text-[11px] text-muted-foreground">{{ t('settings.ai.validateAllOk', { when: fmtRefreshed(modelCatalog.validationCheckedAt) }) }}</p>
                <p v-else class="text-[11px] text-muted-foreground">{{ t('settings.ai.validateHint') }}</p>
              </div>
              <div class="space-y-1.5">
                <div class="flex items-center justify-between">
                  <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.ai.defaultCodexModel') }}</label>
                  <button
                    class="inline-flex items-center gap-1 text-[10px] text-muted-foreground hover:text-foreground transition-colors cursor-pointer disabled:opacity-50"
                    :disabled="modelCatalog.codexLoading"
                    :title="t('settings.ai.reloadCodexModelsTitle')"
                    @click="modelCatalog.refreshCodex()"
                  >
                    <component :is="modelCatalog.codexLoading ? Loader2 : RefreshCw" class="h-3 w-3" :class="{ 'animate-spin': modelCatalog.codexLoading }" :stroke-width="1.75" />
                    {{ modelCatalog.codexLoading ? t('settings.ai.loading') : t('settings.ai.reload') }}
                  </button>
                </div>
                <AppSelect size="sm" v-model="settings.codex_model" :options="codexModelOptions" />
                <p v-if="modelCatalog.codexError" class="text-[11px] text-warning">{{ t('settings.ai.modelsRefreshError') }}</p>
                <p v-else-if="modelCatalog.codexRefreshedAt" class="text-[11px] text-muted-foreground">{{ t('settings.ai.modelsCached', { count: modelCatalog.codexModels.length, when: fmtRefreshed(modelCatalog.codexRefreshedAt) }) }}</p>
                <p v-else class="text-[11px] text-muted-foreground">{{ t('settings.ai.codexRefreshHint') }}</p>
              </div>
              <div class="space-y-1.5">
                <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider flex items-center gap-1.5">
                  <ShieldAlert class="h-3 w-3" :stroke-width="1.75" />{{ t('settings.ai.defaultPermissionMode') }}
                </label>
                <AppSelect
                  size="sm"
                  v-model="settings.default_permission_mode"
                  :options="[
                    { value: 'default', label: t('settings.ai.permAskUi') },
                    { value: 'acceptEdits', label: t('settings.ai.permAcceptEdits') },
                    { value: 'plan', label: t('settings.ai.permPlan') },
                    { value: 'auto', label: t('settings.ai.permAuto') },
                    { value: 'bypassPermissions', label: t('settings.ai.permBypass') },
                  ]"
                />
                <p class="text-[11px] text-muted-foreground leading-relaxed">
                  {{ t('settings.ai.permissionHint') }}
                </p>
              </div>
              <div class="flex items-start justify-between gap-3">
                <div class="min-w-0">
                  <div class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.ai.strictMcp') }}</div>
                  <p class="text-[11px] text-muted-foreground leading-relaxed mt-0.5">{{ t('settings.ai.strictMcpHint') }}</p>
                </div>
                <ToggleSwitch
                  size="md"
                  :checked="settings.mcp_strict_config === 'true'"
                  :label="t('settings.ai.strictMcp')"
                  @toggle="settings.mcp_strict_config = settings.mcp_strict_config === 'true' ? 'false' : 'true'"
                />
              </div>
            </div>

            <div class="h-px bg-border" />

            <!-- Group 2: translation of highlighted text -->
            <div class="space-y-4">
              <div class="flex items-center gap-1.5 text-muted-foreground">
                <Sparkles class="h-3 w-3" :stroke-width="1.75" />
                <span class="text-[11px] font-semibold uppercase tracking-wider">{{ t('settings.ai.translation') }}</span>
              </div>
              <p class="text-[11px] text-muted-foreground leading-relaxed">
                {{ t('settings.ai.translationHint') }}
              </p>
              <div class="space-y-1.5">
                <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.ai.translateEngine') }}</label>
                <AppSelect
                  size="sm"
                  v-model="settings.translate_engine"
                  :options="[
                    { value: 'claude', label: 'claude' },
                    { value: 'codex', label: 'codex' },
                  ]"
                />
              </div>
              <div class="space-y-1.5">
                <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.ai.translateModel') }}</label>
                <AppSelect size="sm" v-model="settings.translate_model" :options="translateModelOptions" />
                <p class="text-[11px] text-muted-foreground">{{ t('settings.ai.translateModelHint') }}</p>
              </div>
              <div class="space-y-1.5">
                <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.ai.targetLanguage') }}</label>
                <AppSelect size="sm" v-model="settings.translate_target_lang" :options="TRANSLATE_TARGET_OPTIONS" />
              </div>
              <div class="space-y-1.5">
                <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.ai.translationStyle') }}</label>
                <AppSelect size="sm" v-model="settings.translate_style" :options="TRANSLATE_STYLE_OPTIONS" />
              </div>
            </div>
        </Card>

        <!-- Usage & Budget section -->
        <Card v-show="activeSection === 'usage'" body-class="p-4 space-y-5">
          <template #header>
            <Gauge class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
            <span class="text-xs font-semibold">{{ t('settings.usage.title') }}</span>
          </template>

            <!-- Context window meter -->
            <div class="space-y-3">
              <div>
                <h3 class="text-xs font-semibold">{{ t('settings.usage.contextMeter') }}</h3>
                <p class="text-[11px] text-muted-foreground leading-relaxed mt-0.5">
                  {{ t('settings.usage.contextMeterHint') }}
                </p>
              </div>
              <div class="grid grid-cols-2 gap-3">
                <div class="space-y-1.5">
                  <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.usage.warnAt') }}</label>
                  <Input v-model="settings.context_warn_percent" type="number" min="1" max="100" placeholder="80" />
                </div>
                <div class="space-y-1.5">
                  <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.usage.limitOverride') }}</label>
                  <Input v-model="settings.context_limit_override" type="number" min="0" :placeholder="t('settings.usage.limitOverridePlaceholder')" />
                </div>
              </div>
              <p class="text-[11px] text-muted-foreground leading-relaxed">
                {{ t('settings.usage.limitOverrideHint') }}
              </p>
            </div>

            <hr class="border-border/60" />

            <!-- Usage budget: run-blocking guardrail -->
            <div class="space-y-3">
              <div>
                <h3 class="text-xs font-semibold">{{ t('settings.usage.budgetTitle') }}</h3>
                <p class="text-[11px] text-muted-foreground leading-relaxed mt-0.5">
                  {{ t('settings.usage.budgetHint') }}
                </p>
              </div>
              <div class="grid grid-cols-2 gap-3">
                <div class="space-y-1.5">
                  <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.usage.block5h') }}</label>
                  <Input v-model="settings.budget_5h_percent" type="number" min="1" max="100" :placeholder="t('settings.usage.emptyOff')" />
                </div>
                <div class="space-y-1.5">
                  <label class="text-[11px] font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.usage.blockWeekly') }}</label>
                  <Input v-model="settings.budget_week_percent" type="number" min="1" max="100" :placeholder="t('settings.usage.emptyOff')" />
                </div>
              </div>
            </div>
        </Card>

        <!-- Prompt Templates section -->
        <Card v-show="activeSection === 'prompts'" body-class="p-4 space-y-6">
          <template #header>
            <FileText class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
            <span class="text-xs font-semibold">{{ t('settings.prompts.title') }}</span>
          </template>

            <!-- Reusable prompt library, picked from the composer dropdown in a run -->
            <section class="space-y-3">
              <div class="flex items-center justify-between gap-2">
                <div class="space-y-0.5">
                  <h3 class="text-xs font-semibold text-foreground">{{ t('settings.prompts.library') }}</h3>
                  <p class="text-[11px] text-muted-foreground">{{ t('settings.prompts.libraryHint') }}</p>
                </div>
                <Button variant="outline" size="sm" class="shrink-0" @click="addSavedPrompt">
                  <Plus class="h-3.5 w-3.5" :stroke-width="2" />
                  {{ t('settings.prompts.addPrompt') }}
                </Button>
              </div>

              <p v-if="!savedPrompts.length" class="rounded-md border border-dashed border-border/70 px-3 py-4 text-center text-xs text-muted-foreground">
                {{ t('settings.prompts.libraryEmpty') }}
              </p>

              <div ref="savedPromptsListRef" class="space-y-1.5">
                <div
                  v-for="(p, i) in savedPrompts"
                  :key="p.id"
                  :data-drag-index="i"
                  class="relative overflow-hidden rounded-md border border-border/70"
                  :class="promptDragFrom === i ? 'bg-background shadow-xl ring-1 ring-primary/40' : 'bg-muted/20'"
                  :style="promptRowStyle(i)"
                >
                  <!-- Collapsed row: grip + toggle on the left, edit + delete actions on the right -->
                  <div class="flex items-center gap-1 pr-1.5 transition-colors hover:bg-muted/40">
                    <button
                      type="button"
                      class="ml-1 flex h-6 w-5 shrink-0 items-center justify-center rounded text-muted-foreground/60 hover:text-foreground hover:bg-accent cursor-grab active:cursor-grabbing touch-none"
                      :title="t('settings.prompts.dragToReorder')"
                      :aria-label="t('settings.prompts.dragToReorder')"
                      @pointerdown="startPromptDrag(i, $event)"
                    >
                      <GripVertical class="h-3.5 w-3.5" :stroke-width="2" />
                    </button>
                    <button
                      type="button"
                      class="flex min-w-0 flex-1 items-center gap-2 py-2 pl-1 pr-3 text-left"
                      :aria-expanded="expandedPromptId === p.id"
                      @click="togglePrompt(p.id)"
                    >
                      <ChevronDown
                        class="h-3.5 w-3.5 shrink-0 text-muted-foreground transition-transform"
                        :class="{ '-rotate-90': expandedPromptId !== p.id }"
                        :stroke-width="2"
                      />
                      <span
                        class="min-w-0 flex-1 truncate text-xs"
                        :class="promptLabel(p) ? 'text-foreground' : 'italic text-muted-foreground'"
                      >
                        {{ promptLabel(p) || t('settings.prompts.untitled', { n: i + 1 }) }}
                      </span>
                    </button>
                    <Button
                      variant="ghost"
                      size="icon-sm"
                      :title="t('common.edit')"
                      :aria-label="t('common.edit')"
                      @click="togglePrompt(p.id)"
                    >
                      <Pencil class="h-3.5 w-3.5" :stroke-width="1.75" />
                    </Button>
                    <Button
                      variant="destructive-ghost"
                      size="icon-sm"
                      :title="t('common.delete')"
                      :aria-label="t('common.delete')"
                      @click="removeSavedPrompt(p.id)"
                    >
                      <Trash2 class="h-3.5 w-3.5" :stroke-width="2" />
                    </Button>
                  </div>

                  <!-- Expanded editor: title and body share the same full width -->
                  <div v-if="expandedPromptId === p.id" class="space-y-1.5 border-t border-border/60 p-3">
                    <Input
                      v-model="p.title"
                      class="w-full"
                      :placeholder="t('settings.prompts.titlePlaceholder', { n: i + 1 })"
                    />
                    <Textarea
                      v-model="p.body"
                      rows="3"
                      class="w-full font-mono"
                      :placeholder="t('settings.prompts.bodyPlaceholder')"
                    />
                  </div>
                </div>
              </div>
            </section>
        </Card>

        </div>

        <!-- Remote Control under its relay / device name / master password
             (wider than the max-w-lg forms to fit the audit table) -->
        <div v-if="!loading && activeSection === 'devices'" class="max-w-3xl">
          <DevicesSettings />
        </div>

        <!-- Backup: export / import the whole Devdy configuration as a file -->
        <div v-if="!loading && activeSection === 'backup'" class="max-w-3xl">
          <SettingsBackup @open-devices="activeSection = 'devices'" />
        </div>

        <!-- Focus board: working hours. Mounted only while shown so it reads the live settings. -->
        <div v-if="!loading && activeSection === 'focus'" class="max-w-lg">
          <FocusSettings />
        </div>

        <!-- Inbox API for the Chrome extension (Slack thread links + translation). Mounted only while
             shown, so opening the section always reads the live port / status. -->
        <div v-if="!loading && activeSection === 'inbox'" class="max-w-lg">
          <InboxApiSettings />
        </div>

        <!-- Slack users marked as customers. Mounted only while shown. -->
        <div v-if="!loading && activeSection === 'slackCustomers'" class="max-w-2xl">
          <SlackCustomersSettings />
        </div>
      </div>
    </div>
  </div>
</template>
