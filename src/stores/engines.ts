import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { listen } from '@tauri-apps/api/event'
import { invoke } from '@/lib/tauri'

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

  const claudeStatus = computed(() => statuses.value.find(s => s.engine === 'claude'))
  const nodeStatus = computed(() => statuses.value.find(s => s.engine === 'node'))
  const codexStatus = computed(() => statuses.value.find(s => s.engine === 'codex'))

  const claudeReady = computed(() => claudeStatus.value?.state === 'ok')
  const nodeReady = computed(() => nodeStatus.value?.state === 'ok')
  const codexReady = computed(() => codexStatus.value?.state === 'ok')

  /** True when claude or node is not ok and user hasn't dismissed the setup. */
  const showSetup = computed(() => {
    if (setupDismissed.value) return false
    if (statuses.value.length === 0) return false
    const claudeMissing = claudeStatus.value?.state === 'missing' && !claudeStatus.value?.installedVersion
    const nodeMissing = nodeStatus.value?.state === 'missing' && !nodeStatus.value?.installedVersion
    return claudeMissing || nodeMissing
  })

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

  async function install(engine: EngineId): Promise<void> {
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
    await invoke('engines_cancel_install', { engine }).catch(() => {})
    await fetchStatus()
  }

  async function gc(): Promise<void> {
    await invoke('engines_gc', { force: true })
    await fetchDiskUsage()
  }

  async function uninstall(engine: EngineId): Promise<void> {
    await invoke('engines_uninstall', { engine })
    await fetchStatus()
  }

  async function openDir(): Promise<void> {
    await invoke('engines_open_dir')
  }

  function dismissSetup() {
    setupDismissed.value = true
    try { sessionStorage.setItem('devdy_engine_setup_dismissed', '1') } catch { /* ignore */ }
  }

  function openSetup() {
    setupDismissed.value = false
    setupStep.value = 1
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
      // Don't apply progress if the engine is no longer in installing state (e.g., after cancel)
      if (idx >= 0 && statuses.value[idx].state === 'installing') {
        statuses.value[idx] = { ...statuses.value[idx], state: 'installing', progress: prog, error: null }
      }
    })

    // U9 background-update unit emits this when an engine finishes installing
    // or transitions state at startup. Re-fetch the full status on receipt.
    const unlistenStatus = await listen('engine://status', () => {
      fetchStatus().catch(() => {})
    })

    _unlistenFns = [unlistenProgress, unlistenStatus]

    await fetchStatus()
  }

  return {
    statuses,
    diskUsage,
    loading,
    setupDismissed,
    setupStep,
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
