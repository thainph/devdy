/**
 * RadarSource implementation for the web desktop layout (T6).
 * Backed by the controller session's onFrame('radar', …), `radar_list`,
 * `radar_refresh` and `radar_settings_set`.
 *
 * Loading ends with the frame or with the command's refusal (a refused or
 * undelivered read shows an error, never a spinner forever). The settings
 * the dialogs edit (`settings`, a {@link RadarSettingsPort}) are the Host's:
 * an edit applies here at once and is written back, debounced.
 */
import { computed, onBeforeUnmount, reactive, ref, watch, type ComputedRef } from 'vue'
import type { RadarSettingsPort } from '@/components/radar/radarSettingsPort'
import { DEFAULT_THRESHOLDS, type RadarStage, type RadarThresholds, type StageMap } from '@/lib/deliveryRadar'
import { parseDoneRules, parsePhoneThresholds } from '@/lib/radarPhone'
import {
  assigneesOf,
  normalizeStages,
  normalizeTesters,
  roleIn,
  savedSettings,
  statusOptionsOf,
  withHidden,
  type BoardLike,
  type HiddenList,
} from '@/lib/radarSettings'
import type { RadarSource } from '@/lib/ports/index'
import {
  FEATURE_RADAR,
  FEATURE_RADAR_ACTIONS,
  hostHas,
  radarListCmd,
  radarRefreshCmd,
  radarSettingsSetCmd,
  type CmdPayload,
  type RadarBoardWire,
  type RadarSnapshotWire,
} from '../../protocol'
import { useControllerSession } from '../../session'

/** A GitHub fetch whose frame never came (the Host went away mid-fetch). */
const REFRESH_GIVE_UP_MS = 120_000
/** Typing a threshold writes once it settles. */
const SAVE_DEBOUNCE_MS = 500

export interface WebRadarSource extends RadarSource {
  /** The projects with a board (null: an older Host that does not say). */
  boards: ComputedRef<readonly RadarBoardWire[] | null>
  /** The last refresh's per-project fetch errors. */
  errors: ComputedRef<Record<string, string>>
  /** Why the last read was refused / undelivered; null when it went through. */
  failed: ComputedRef<string | null>
  /** Refresh from GitHub and edit the settings (`radar_actions`). */
  canAct: ComputedRef<boolean>
  /** The saved boards, by project. */
  boardOf: (projectId: string) => (BoardLike & { truncated?: boolean; skippedNonGithub?: boolean }) | null
  /** `force`: fetch from GitHub first (the desktop's Refresh button). */
  refresh(projectIds?: string[], opts?: { force?: boolean }): void
  /** What the settings dialogs edit (provide it as `RADAR_SETTINGS_KEY`). */
  settings: RadarSettingsPort
}

export function createRadarSource(): WebRadarSource {
  const session = useControllerSession()
  const { send, onFrame, hostFeatures } = session

  const snapshots = ref<readonly RadarSnapshotWire[]>([])
  const boards = ref<readonly RadarBoardWire[] | null>(null)
  const errors = ref<Record<string, string>>({})
  const failed = ref<string | null>(null)
  const listing = ref(false)
  const refreshing = ref(false)
  let giveUp: ReturnType<typeof setTimeout> | null = null

  const canAct = computed(() => hostHas(hostFeatures.value, FEATURE_RADAR_ACTIONS))

  const projectNames = computed<Record<string, string>>(() => {
    const out: Record<string, string> = {}
    for (const p of session.runStore.state.projectList) out[p.id] = p.name
    return out
  })

  // ── Settings (the Host's; edited here, written back) ────────────────────────
  const state = reactive({
    thresholds: { ...DEFAULT_THRESHOLDS } as RadarThresholds,
    stages: {} as StageMap,
    testers: [] as string[],
    hidden: [] as HiddenList,
  })
  /** Applying the Host's copy (not an edit to write back). */
  let applying = false
  let saveTimer: ReturnType<typeof setTimeout> | null = null

  function applyFrameSettings(doneRulesRaw: unknown, thresholdsRaw: unknown): void {
    if (saveTimer) return // an edit not written yet wins over an older copy
    applying = true
    if (thresholdsRaw !== undefined) Object.assign(state.thresholds, parsePhoneThresholds(thresholdsRaw))
    if (doneRulesRaw !== undefined) {
      const rules = parseDoneRules(doneRulesRaw)
      state.stages = { ...(rules.stages ?? {}) }
      state.testers = [...(rules.testers ?? [])]
      state.hidden = [...(rules.hidden ?? []), ...(rules.hideUnassigned ? [null] : [])]
    }
    applying = false
  }

  function flush(): void {
    if (saveTimer) clearTimeout(saveTimer)
    saveTimer = null
    if (!canAct.value) return
    const next = savedSettings(state.thresholds, state.stages, state.testers, state.hidden)
    send(radarSettingsSetCmd({ ...next }), (accepted, reason) => {
      if (!accepted) failed.value = reason ?? 'failed'
    })
  }
  watch(
    state,
    () => {
      if (applying) return
      if (saveTimer) clearTimeout(saveTimer)
      saveTimer = setTimeout(flush, SAVE_DEBOUNCE_MS)
    },
    { deep: true, flush: 'sync' },
  )

  const boardMap = computed(() => {
    const out: Record<string, BoardLike & { truncated?: boolean; skippedNonGithub?: boolean }> = {}
    for (const s of snapshots.value) {
      const b = s.board as Record<string, unknown> | null
      if (b && typeof b === 'object' && Array.isArray(b.milestones)) out[s.projectId] = b as unknown as BoardLike
    }
    return out
  })

  const settings: RadarSettingsPort = reactive({
    thresholds: state.thresholds,
    stages: computed(() => state.stages),
    testers: computed(() => state.testers),
    hidden: computed(() => state.hidden),
    isHidden: (login: string | null) => state.hidden.includes(login === null ? null : login.toLowerCase()),
    setHidden: (login: string | null, off: boolean) => {
      state.hidden = withHidden(state.hidden, login, off)
    },
    roleOf: (login: string) => roleIn(state.testers, login),
    assigneesFor: (ids: string[]) => assigneesOf(boardMap.value, ids),
    statusOptionsFor: (ids: string[]) => statusOptionsOf(boardMap.value, ids),
    setStages: (next: Record<string, RadarStage>) => {
      state.stages = normalizeStages(next)
    },
    setTesters: (logins: string[]) => {
      state.testers = normalizeTesters(logins)
    },
  }) as unknown as RadarSettingsPort

  const doneRules = computed(() => ({
    stages: state.stages,
    testers: state.testers,
    hidden: state.hidden.filter((l): l is string => l !== null),
    hideUnassigned: state.hidden.includes(null),
  }))

  const updatedAt = computed<number | null>(() => {
    if (!snapshots.value.length) return null
    return Math.min(...snapshots.value.map((s) => s.savedAt))
  })

  function endRefresh(): void {
    refreshing.value = false
    if (giveUp) clearTimeout(giveUp)
    giveUp = null
  }

  const off = onFrame('radar', (p) => {
    snapshots.value = p.snapshots
    if (p.boards) boards.value = p.boards
    applyFrameSettings(p.doneRules, p.thresholds)
    listing.value = false
    failed.value = null
    // A refresh's frame (it lists each project's failure, none = `{}`).
    if (p.errors) {
      errors.value = p.errors
      endRefresh()
    }
  })
  onBeforeUnmount(() => {
    off()
    endRefresh()
    if (saveTimer) flush()
  })

  /** Send a read; a refusal / undelivered command ends the loading at once.
   * An accepted list ends it too (its frame, if any, came first). */
  function request(cmd: CmdPayload, onFail: () => void, onOk?: () => void): void {
    const sent = send(cmd, (accepted, reason) => {
      if (accepted) return onOk?.()
      failed.value = reason ?? 'failed'
      onFail()
    })
    if (!sent) {
      failed.value = 'connection_lost'
      onFail()
    }
  }

  function refresh(projectIds: string[] = [], opts: { force?: boolean } = {}): void {
    if (!hostHas(hostFeatures.value, FEATURE_RADAR)) return
    if (opts.force && canAct.value) {
      refreshing.value = true
      if (giveUp) clearTimeout(giveUp)
      giveUp = setTimeout(endRefresh, REFRESH_GIVE_UP_MS)
      request(radarRefreshCmd(projectIds), endRefresh)
      return
    }
    listing.value = true
    request(
      radarListCmd(projectIds),
      () => (listing.value = false),
      () => {
        listing.value = false
        failed.value = null
      },
    )
  }

  return {
    snapshots: computed(() => snapshots.value),
    projectNames,
    doneRules,
    thresholds: computed(() => ({ ...state.thresholds })),
    updatedAt,
    loading: computed(() => listing.value || refreshing.value),
    refresh,
    boards: computed(() => boards.value),
    errors: computed(() => errors.value),
    failed: computed(() => failed.value),
    canAct,
    boardOf: (id) => boardMap.value[id] ?? null,
    settings,
  }
}
