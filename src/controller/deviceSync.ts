/**
 * Device sync from the browser (host feature `device_sync`): the Host pulls the latest data
 * from another of the owner's online Devdy desktops. One flow for both layouts (the phone's
 * Setting page and the desktop-browser Settings → Devices dialog):
 * devices → categories → analyzing (progress) → review (conflicts) → applying → report.
 *
 * Only a key the Host remembers is used (devices without one are shown, not pickable), only
 * the web categories, and a plan that needs a project decision cannot be applied here — the
 * Host refuses all of these too. A cancelled plan is discarded on the Host.
 */
import { computed, onBeforeUnmount, reactive, ref, type ComputedRef } from 'vue'
import {
  initialChoices,
  type LastSync,
  type PlanSummary,
  type SyncCategories,
  type SyncCategory,
  type SyncProgress,
  type SyncReport,
  type SyncSide,
} from '@/lib/deviceSync'
import {
  applyBlock,
  defaultWebCategories,
  deviceSelectable,
  isWebSyncCategory,
  planKeptAfterApplyFailure,
  stepAfterFailure,
  webCategoryKeys,
  type RemoteSyncDevice,
  type RemoteSyncStep,
} from '@/lib/deviceSyncRemote'
import {
  FEATURE_DEVICE_SYNC,
  deviceSyncAnalyzeCmd,
  deviceSyncApplyCmd,
  deviceSyncDevicesCmd,
  deviceSyncDiscardCmd,
  hostHas,
  type CmdPayload,
} from './protocol'
import { useControllerSession } from './session'

function newId(): string {
  return typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID()
    : `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`
}

export interface DeviceSyncFlowState {
  step: RemoteSyncStep
  /** null until the Host answered the first listing. */
  devices: RemoteSyncDevice[] | null
  loadingDevices: boolean
  /** Code of a failed listing. */
  devicesError: string | null
  last: LastSync | null
  picked: RemoteSyncDevice | null
  categories: SyncCategories
  progress: SyncProgress | null
  plan: PlanSummary | null
  choices: Record<string, SyncSide>
  report: SyncReport | null
  /** Code of the last failure (analysis, apply, refusal). */
  error: string | null
}

export interface DeviceSyncFlow {
  available: ComputedRef<boolean>
  state: DeviceSyncFlowState
  /** The plan cannot be applied from here (`project_match_required`), else null. */
  blocked: ComputedRef<'project_match_required' | null>
  loadDevices(): void
  pick(d: RemoteSyncDevice): void
  setCategory(k: SyncCategory, on: boolean): void
  analyze(): void
  choose(id: string, side: SyncSide): void
  chooseAll(side: SyncSide): void
  apply(): void
  /** Back one step; a plan under review is discarded on the Host. */
  back(): void
  /** Drop everything (the plan on the Host too) and start over at the device list. */
  reset(): void
}

export function createDeviceSyncFlow(): DeviceSyncFlow {
  const session = useControllerSession()
  const available = computed(() => hostHas(session.hostFeatures.value, FEATURE_DEVICE_SYNC))
  const state = reactive<DeviceSyncFlowState>({
    step: 'devices',
    devices: null,
    loadingDevices: false,
    devicesError: null,
    last: null,
    picked: null,
    categories: defaultWebCategories(),
    progress: null,
    plan: null,
    choices: {},
    report: null,
    error: null,
  })
  /** The analysis / apply whose frames this flow follows. */
  const requestId = ref<string | null>(null)

  const blocked = computed(() => (state.plan ? applyBlock(state.plan) : null))

  function send(cmd: CmdPayload, onRefused?: (code: string) => void): boolean {
    const sent = session.send(cmd, (accepted, reason) => {
      if (!accepted) onRefused?.(reason ?? 'sync_failed')
    })
    if (!sent) onRefused?.('connection_lost')
    return sent
  }

  const offs = [
    session.onFrame('device_sync_devices', (p) => {
      state.loadingDevices = false
      state.last = p.last ?? state.last
      if (p.ok) {
        state.devices = p.devices
        state.devicesError = null
        // The picked device went offline or lost its key: pick again.
        if (state.step === 'devices' && state.picked && !p.devices.some((d) => d.deviceId === state.picked?.deviceId && deviceSelectable(d)))
          state.picked = null
      } else {
        state.devicesError = p.error ?? 'sync_failed'
      }
    }),
    session.onFrame('device_sync_progress', (p) => {
      if (p.request_id === requestId.value) state.progress = p.progress
    }),
    session.onFrame('device_sync_result', (p) => {
      if (p.request_id !== requestId.value) return
      requestId.value = null
      if (!p.ok) {
        if (p.op === 'apply') applyFailed(p.error ?? 'sync_failed')
        else fail(p.error ?? 'sync_failed')
        return
      }
      if (p.op === 'analyze' && p.plan) {
        state.plan = p.plan
        state.choices = initialChoices(p.plan.conflicts)
        state.step = 'review'
      } else if (p.op === 'apply' && p.report) {
        state.report = p.report
        state.plan = null
        state.step = 'report'
        loadDevices()
      }
    }),
  ]
  onBeforeUnmount(() => {
    for (const off of offs) off()
    discardPlan()
  })

  function fail(code: string): void {
    state.error = code
    state.progress = null
    state.step = stepAfterFailure(state.step)
  }

  /** An apply failed: back to the review while the Host still holds the plan, else analyse again. */
  function applyFailed(code: string): void {
    fail(code)
    if (!planKeptAfterApplyFailure(code)) {
      state.plan = null
      state.choices = {}
      state.step = 'categories'
    }
  }

  function discardPlan(): void {
    if (state.plan) send(deviceSyncDiscardCmd(state.plan.planId))
    state.plan = null
    state.choices = {}
  }

  function loadDevices(): void {
    if (!available.value) return
    state.loadingDevices = true
    send(deviceSyncDevicesCmd(), (code) => {
      state.loadingDevices = false
      state.devicesError = code
    })
  }

  function pick(d: RemoteSyncDevice): void {
    if (!deviceSelectable(d) || state.step !== 'devices') return
    state.picked = d
    state.error = null
    state.step = 'categories'
  }

  function setCategory(k: SyncCategory, on: boolean): void {
    if (!isWebSyncCategory(k)) return
    state.categories = { ...state.categories, [k]: on }
  }

  function analyze(): void {
    const d = state.picked
    const categories = webCategoryKeys(state.categories)
    if (!d || !categories.length || state.step !== 'categories') return
    const id = newId()
    requestId.value = id
    state.error = null
    state.progress = { phase: 'connecting', received: 0, total: 0 }
    state.step = 'analyzing'
    send(deviceSyncAnalyzeCmd({ requestId: id, deviceId: d.deviceId, alias: d.alias, categories }), (code) => {
      if (requestId.value !== id) return
      requestId.value = null
      fail(code)
    })
  }

  function choose(id: string, side: SyncSide): void {
    state.choices = { ...state.choices, [id]: side }
  }

  function chooseAll(side: SyncSide): void {
    state.choices = Object.fromEntries((state.plan?.conflicts ?? []).map((c) => [c.id, side]))
  }

  function apply(): void {
    const plan = state.plan
    if (!plan || blocked.value || state.step !== 'review') return
    const id = newId()
    requestId.value = id
    state.error = null
    state.progress = { phase: 'applying', received: 0, total: 0 }
    state.step = 'applying'
    send(
      deviceSyncApplyCmd({ requestId: id, planId: plan.planId, choices: state.choices, clientMsgId: id }),
      (code) => {
        if (requestId.value !== id) return
        requestId.value = null
        applyFailed(code)
      },
    )
  }

  function back(): void {
    state.error = null
    if (state.step === 'review') {
      discardPlan()
      state.step = 'categories'
    } else if (state.step === 'categories') {
      state.step = 'devices'
      state.picked = null
    }
  }

  function reset(): void {
    discardPlan()
    requestId.value = null
    state.step = 'devices'
    state.picked = null
    state.progress = null
    state.report = null
    state.error = null
    state.categories = defaultWebCategories()
    loadDevices()
  }

  return { available, state, blocked, loadDevices, pick, setCategory, analyze, choose, chooseAll, apply, back, reset }
}
