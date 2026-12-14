import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { listen } from '@tauri-apps/api/event'
import { invoke } from '@/lib/tauri'
import { i18n } from '@/i18n'
import { useToast } from '@/composables/useToast'
import { engineErrorMessageKey, shouldApplyProgress } from '@/lib/engines'

export type EngineId = 'claude' | 'codex' | 'node'
export type EngineState = 'checking' | 'ok' | 'missing' | 'outdated' | 'installing' | 'broken' | 'error'
export type InstallPhase = 'downloading' | 'verifying' | 'extracting' | 'finalizing'

export interface InstallProgress {
  engine: EngineId
  version: string
  phase: InstallPhase
  downloadedBytes: number
  totalBytes: number | null
}

export interface EngineStatus {
  engine: EngineId
  requiredVersion: string
  installedVersion: string | null
  path: string | null
  state: EngineState
  progress: InstallProgress | null
  error: string | null
}

export interface EngineError {
  code: string
  engine: EngineId | null
  message: string
}

export interface EngineUsageEntry {
  engine: EngineId
  currentBytes: number
  oldBytes: number
}

export interface EngineDiskUsage {
  totalBytes: number
  reclaimableBytes: number
  engines: EngineUsageEntry[]
}

export const useEnginesStore = defineStore('engines', () => {
  const statuses = ref<EngineStatus[]>([])
  const diskUsage = ref<EngineDiskUsage | null>(null)
  const loading = ref(false)

  // Setup overlay: dismissed persists to sessionStorage so a reload re-shows
  // the overlay if engines still aren't ready, but clicking "Do this later"
  // hides it for the rest of the session.
  let _initialDismissed = false
  try { _initialDismissed = sessionStorage.getItem('devdy_engine_setup_dismissed') === '1' } catch { /* ignore */ }
  const setupDismissed = ref<boolean>(_initialDismissed)

  // Setup step: 1 = install engines, 2 = login Claude
  const setupStep = ref<1 | 2>(1)

  // True while the user is actively in the setup flow. Set to true in init()
  // when required engines are found missing; set to false only when the user
  // explicitly dismisses (clicks "Do this later" or completes step 2). Never
  // re-derived from engine status so a finished install does not auto-close the
  // overlay — that was the bug this ref fixes.
  const inSetupFlow = ref<boolean>(false)

  const claudeStatus = computed(() => statuses.value.find(s => s.engine === 'claude'))
  const nodeStatus = computed(() => statuses.value.find(s => s.engine === 'node'))
  const codexStatus = computed(() => statuses.value.find(s => s.engine === 'codex'))

  const claudeReady = computed(() => claudeStatus.value?.state === 'ok')
  const nodeReady = computed(() => nodeStatus.value?.state === 'ok')
  const codexReady = computed(() => codexStatus.value?.state === 'ok')

  /** True while the setup overlay should be shown. Stable: not re-derived from
   *  engine status so a finished install does not auto-close the overlay. */
  const showSetup = computed(() => !setupDismissed.value && inSetupFlow.value)

  /** True when the app can start claude sessions (claude + node ready). */
  const canRunClaude = computed(() => claudeReady.value && nodeReady.value)
  /** True when the app can start codex sessions. */
  const canRunCodex = computed(() => codexReady.value && nodeReady.value)

  /** Reason code for why claude sessions can't start (for tooltip). */
  const claudeBlockReason = computed((): string | null => {
    if (canRunClaude.value) return null
    if (!nodeReady.value) return 'engine_missing_node'
    return claudeStatus.value?.error ?? 'engine_missing'
  })

  function statusForEngine(id: EngineId): EngineStatus | undefined {
    return statuses.value.find(s => s.engine === id)
  }

  async function fetchStatus() {
    loading.value = true
    try {
      statuses.value = await invoke<EngineStatus[]>('engines_status')
    } finally {
      loading.value = false
    }
  }

  async function fetchDiskUsage() {
    try {
      diskUsage.value = await invoke<EngineDiskUsage>('engines_disk_usage')
    } catch {
      // best-effort
    }
  }

  // Engines whose install the user cancelled: progress events still in flight
  // from that job are ignored until a new install of the engine starts.
  const cancelled = new Set<EngineId>()

  async function install(engine: EngineId): Promise<void> {
    cancelled.delete(engine)
    // Optimistically set to installing so the UI reacts immediately.
    const idx = statuses.value.findIndex(s => s.engine === engine)
    if (idx >= 0) {
      statuses.value[idx] = {
        ...statuses.value[idx],
        state: 'installing',
        progress: null,
        error: null,
      }
    }
    try {
      await invoke('engines_install', { engine })
    } catch (e) {
      const err = e as { code?: string; message?: string }
      if (idx >= 0) {
        statuses.value[idx] = { ...statuses.value[idx], state: 'error', error: err?.code ?? String(e) }
      }
      throw e
    } finally {
      await fetchStatus()
    }
  }

  async function cancelInstall(engine: EngineId): Promise<void> {
    cancelled.add(engine)
    await invoke('engines_cancel_install', { engine }).catch(() => {})
    await fetchStatus()
  }

  async function gc(): Promise<void> {
    await invoke('engines_gc', { force: true })
    await fetchDiskUsage()
  }

  /** Never throws: a refusal (e.g. `engine_in_use`) shows as a toast. */
  async function uninstall(engine: EngineId): Promise<void> {
    try {
      await invoke('engines_uninstall', { engine })
    } catch (e) {
      useToast().toast.error(i18n.global.t(engineErrorMessageKey(e)))
    }
    await fetchStatus().catch(() => {})
  }

  async function openDir(): Promise<void> {
    await invoke('engines_open_dir')
  }

  function dismissSetup() {
    inSetupFlow.value = false
    setupDismissed.value = true
    try { sessionStorage.setItem('devdy_engine_setup_dismissed', '1') } catch { /* ignore */ }
  }

  function openSetup() {
    setupDismissed.value = false
    setupStep.value = 1
    inSetupFlow.value = true
    try { sessionStorage.removeItem('devdy_engine_setup_dismissed') } catch { /* ignore */ }
  }

  function advanceToLoginStep() {
    setupStep.value = 2
  }

  let _unlistenFns: Array<() => void> = []

  /** Call once at app startup; keeps listening for progress and status events. */
  async function init() {
    if (_unlistenFns.length > 0) return

    // Progress updates during install (emitted by engines_install command).
    const unlistenProgress = await listen<InstallProgress>('engine://progress', (event) => {
      const prog = event.payload
      const idx = statuses.value.findIndex(s => s.engine === prog.engine)
      // Also starts showing an install begun elsewhere (the background updater),
      // but never revives one the user just cancelled.
      if (idx >= 0 && shouldApplyProgress(statuses.value[idx].state, cancelled.has(prog.engine))) {
        statuses.value[idx] = { ...statuses.value[idx], state: 'installing', progress: prog, error: null }
      }
    })

    // Emitted when an install starts (state `installing`, whoever started it)
    // and ends, and on other state changes. A start is applied as is: a fetch
    // right now could still miss it (the job has not taken its lock yet).
    const unlistenStatus = await listen<EngineStatus | null>('engine://status', (event) => {
      const st = event.payload
      const idx = st ? statuses.value.findIndex(s => s.engine === st.engine) : -1
      if (st && idx >= 0 && st.state === 'installing') {
        cancelled.delete(st.engine)
        statuses.value[idx] = { ...st, progress: st.progress ?? statuses.value[idx].progress }
        return
      }
      fetchStatus().catch(() => {})
    })

    _unlistenFns = [unlistenProgress, unlistenStatus]

    await fetchStatus()
    // After the first status load, open the setup overlay when required engines
    // are genuinely missing (no installed version) and the session hasn't
    // dismissed it. Re-opening the app mid-install will also hit this path.
    if (!setupDismissed.value && statuses.value.length > 0) {
      const claudeMissing = claudeStatus.value?.state === 'missing' && !claudeStatus.value?.installedVersion
      const nodeMissing = nodeStatus.value?.state === 'missing' && !nodeStatus.value?.installedVersion
      if (claudeMissing || nodeMissing) inSetupFlow.value = true
    }
  }

  return {
    statuses,
    diskUsage,
    loading,
    setupDismissed,
    setupStep,
    inSetupFlow,
    claudeStatus,
    nodeStatus,
    codexStatus,
    claudeReady,
    nodeReady,
    codexReady,
    showSetup,
    canRunClaude,
    canRunCodex,
    claudeBlockReason,
    statusForEngine,
    fetchStatus,
    fetchDiskUsage,
    install,
    cancelInstall,
    gc,
    uninstall,
    openDir,
    dismissSetup,
    openSetup,
    advanceToLoginStep,
    init,
  }
})
