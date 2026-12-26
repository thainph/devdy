// The run's engine / model / permission selection (two tiers only: the global
// default, or a per-run choice), the engine-not-ready and Codex-not-logged-in
// banners, and the composer's run settings menu.
import { computed, ref, type Ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { useRouter } from 'vue-router'
import { invoke } from '@/lib/tauri'
import type { RunRecord } from '@/stores/runs'
import { useRunsStore } from '@/stores/runs'
import { useAppSettingsStore } from '@/stores/appSettings'
import { useCodexAccountsStore } from '@/stores/codexAccounts'
import { useEnginesStore, type EngineId } from '@/stores/engines'
import { useModelCatalogStore } from '@/stores/modelCatalog'
import { settingsModelForEngine } from '@/lib/runSettings'
import { MODEL_OPTIONS, withCurrentModel } from '@/lib/engineOptions'
import { shortModelLabel } from '@/lib/modelShortLabel'
import { chipModelOptions } from '@/lib/runViewHelpers'
import { useToast } from '@/composables/useToast'

export function useRunSettings(deps: {
  currentRunId: Readonly<Ref<string | null>>
  currentRun: Readonly<Ref<RunRecord | undefined>>
  currentStatus: Readonly<Ref<string>>
  runSettingsRoot: Readonly<Ref<HTMLElement | null>>
}) {
  const { currentRunId, currentRun, currentStatus, runSettingsRoot } = deps
  const { t } = useI18n()
  const router = useRouter()
  const { toast } = useToast()
  const runsStore = useRunsStore()
  const appSettings = useAppSettingsStore()
  const codexAccounts = useCodexAccountsStore()
  const enginesStore = useEnginesStore()
  const modelCatalog = useModelCatalogStore()

  // Engine comes from the loaded run; falls back to the global settings default.
  const effectiveEngine = computed(() =>
    currentRun.value?.engine || appSettings.settings?.default_engine || 'claude',
  )

  // Engine banner: show when the run's engine is not ready. Only meaningful
  // once a run is loaded (fetched); before that the composer isn't visible.
  const engineBannerStatus = computed(() => {
    if (!currentRunId.value) return null
    // Node is required for every run regardless of engine.
    const nodeSt = enginesStore.statusForEngine('node')
    if (nodeSt && nodeSt.state !== 'ok' && nodeSt.state !== 'checking') return nodeSt
    const eng = effectiveEngine.value as EngineId
    const st = enginesStore.statusForEngine(eng)
    if (!st || st.state === 'ok' || st.state === 'checking') return null
    return st
  })
  // Codex not-logged-in banner: show when a Codex run failed and the run's
  // specific account needs login. W2 marks the account needs_login after detecting
  // codex_not_logged_in from the sidecar. Fields are optional (W2/G1 may not have
  // shipped yet) — fall back to the default account safely.
  // codexNeedsLoginAccountId holds the account_id from the codex_account_needs_login
  // event so the banner can resolve before fetchRuns completes. Reset when run changes.
  const codexNeedsLoginAccountId = ref<string | null>(null)
  const runCodexAccountId = computed(() => currentRun.value?.codex_account_origin ?? currentRun.value?.codex_account_id ?? codexNeedsLoginAccountId.value ?? null)
  const runCodexAccount = computed(() => {
    const id = runCodexAccountId.value
    if (id) return codexAccounts.accounts.find(a => a.id === id) ?? null
    return codexAccounts.defaultAccount
  })
  const codexNotLoggedIn = computed(() =>
    effectiveEngine.value === 'codex' &&
    currentStatus.value === 'failed' &&
    runCodexAccount.value?.status === 'needs_login',
  )
  const codexNotLoggedInLabel = computed(() => runCodexAccount.value?.label ?? null)
  // Model pinned on the current run (null = follow Settings).
  const pinnedModel = computed(() => currentRun.value?.model_pin ?? null)
  const runSettingsOpen = ref(false)
  const engineBadgeLabel = computed(() => effectiveEngine.value === 'codex' ? 'Codex' : 'Claude')
  const runSettingsTitle = computed(() => t('run.runSettingsTitle', { engine: engineBadgeLabel.value }))
  function openAppSettings(section = 'ai') {
    router.push({ path: '/settings', query: { section } }).catch(() => {})
  }
  function toggleRunSettingsMenu() {
    runSettingsOpen.value = !runSettingsOpen.value
  }
  function closeRunSettingsMenu() {
    runSettingsOpen.value = false
  }
  function onRunSettingsPointerDown(e: MouseEvent) {
    if (!runSettingsOpen.value) return
    const target = e.target
    if (!(target instanceof Element)) return
    if (runSettingsRoot.value?.contains(target)) return
    if (target.closest('[data-app-select-dropdown]')) return
    closeRunSettingsMenu()
  }
  // One unified picker: Claude + Codex models in a single grouped list, so the
  // chosen model implies the engine and no separate engine selector is needed.
  // Option tables live in @/lib/engineOptions (shared with the remote controller):
  // Claude's is curated + annotated with the last validation sweep; Codex's is
  // whatever `codex debug models` last reported.
  //
  // The model that an empty (Default) pick resolves to, read reactively from the
  // global settings so changing the default in Settings is reflected here at once.
  const globalDefaultModel = computed(() =>
    settingsModelForEngine(effectiveEngine.value, appSettings.settings),
  )
  const modelOptions = computed(() => {
    const eng = effectiveEngine.value
    const def = globalDefaultModel.value
    const defLabel = def ? t('run.modelDefaultWith', { model: def }) : t('run.modelDefault')
    // Only include models for the current engine — engine switching goes through handoff.
    let opts = eng === 'codex'
      ? modelCatalog.codexOptions(MODEL_OPTIONS.codex)
      : modelCatalog.withValidation(MODEL_OPTIONS.claude)
    // Keep an off-table pinned id selectable (a dropped/aliased model id).
    const cur = pinnedModel.value
    if (cur && !opts.some(o => o.value === cur)) opts = withCurrentModel(opts, cur)
    return [
      { value: '', label: defLabel },
      ...opts.filter(o => o.value !== ''),
    ]
  })
  // Chip-style model options for the new popover: exclude the Default entry
  // (always shown as a separate chip) and map labels to short names.
  const modelOptionsForChips = computed(() => chipModelOptions(modelOptions.value))
  const defaultModelShortLabel = computed(() => shortModelLabel(globalDefaultModel.value))
  // Engine is locked once the run has started (fetched = ready to send first msg).
  const engineLocked = computed(() => currentStatus.value !== 'fetched')
  const isCustom = computed(() => {
    if (pinnedModel.value) return true
    if (permissionMode.value) return true
    if (engineLocked.value) return false // engine can't change once locked
    return effectiveEngine.value !== (appSettings.settings?.default_engine || 'claude')
  })
  async function onModelSelect(value: string) {
    const id = currentRunId.value
    if (!id) return // picker disabled when no run is selected
    try {
      await runsStore.setRunModelPin(id, value || null)
    } catch (e) {
      toast.error(String(e))
    }
  }
  function friendlyEngineError(e: unknown): string {
    const msg = String(e)
    if (msg.includes('engine_locked')) return t('run.engineLocked')
    if (msg.includes('invalid_engine')) return t('run.invalidEngine')
    if (msg.includes('model_rejected')) return t('run.modelRejected')
    return msg
  }
  async function onSelectEngine(newEngine: string) {
    const id = currentRunId.value
    if (!id || engineLocked.value) return
    if (newEngine === effectiveEngine.value) return // no-op when already selected
    try {
      await invoke('set_run_engine', { runId: id, engine: newEngine })
    } catch (e) {
      toast.error(friendlyEngineError(e))
    }
  }
  async function onResetSettings() {
    const id = currentRunId.value
    if (!id) return
    permissionMode.value = ''
    const defaultEngine = appSettings.settings?.default_engine || 'claude'
    const tasks: Promise<unknown>[] = []
    if (pinnedModel.value) tasks.push(runsStore.setRunModelPin(id, null))
    if (!engineLocked.value && effectiveEngine.value !== defaultEngine) {
      tasks.push(invoke('set_run_engine', { runId: id, engine: null }))
    }
    try {
      await Promise.all(tasks)
    } catch (e) {
      toast.error(friendlyEngineError(e))
    }
  }
  const permissionMode = ref('')

  return {
    effectiveEngine,
    engineBannerStatus,
    codexNeedsLoginAccountId,
    runCodexAccount,
    codexNotLoggedIn,
    codexNotLoggedInLabel,
    pinnedModel,
    runSettingsOpen,
    engineBadgeLabel,
    runSettingsTitle,
    openAppSettings,
    toggleRunSettingsMenu,
    closeRunSettingsMenu,
    onRunSettingsPointerDown,
    globalDefaultModel,
    modelOptionsForChips,
    defaultModelShortLabel,
    engineLocked,
    isCustom,
    onModelSelect,
    onSelectEngine,
    onResetSettings,
    permissionMode,
  }
}
