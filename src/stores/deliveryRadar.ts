import { defineStore } from 'pinia'
import { computed, ref, watch } from 'vue'
import { listen } from '@tauri-apps/api/event'
import { invoke } from '@/lib/tauri'
import {
  assigneesOf, normalizeStages, normalizeTesters, roleIn, statusOptionsOf, withHidden, type StatusOptionInfo,
} from '@/lib/radarSettings'
import {
  DEFAULT_THRESHOLDS, type DoneRules, type RadarIssue, type RadarMilestoneGroup, type RadarRole, type RadarStage,
  type RadarThresholds, type StageMap,
} from '@/lib/deliveryRadar'

/** Mirrors the Rust `MilestoneBoard` (only what the radar reads). */
interface MilestoneBoard {
  milestones: RadarMilestoneGroup[]
  fetchedAt: string
  boardLinked: boolean
  truncated: boolean
  skippedNonGithub: boolean
  /** Status options of the board, in board order (missing in old snapshots). */
  statusOptions?: { name: string, color: string | null }[]
}

export type { StatusOptionInfo }

export interface ProjectBoardState {
  board: MilestoneBoard
  savedAt: number
}

// Cross-window persistence: the radar lives in its own OS window (own JS
// context), so each project's last board is mirrored to localStorage — a fresh
// window or a cold start paints at once, then revalidates in the background.
const PERSIST_PREFIX = 'devdy:radarBoard:'
const THRESHOLDS_KEY = 'devdy:radarThresholds'
const STAGES_KEY = 'devdy:radarStatusStages'
const TESTERS_KEY = 'devdy:radarTesters'
const HIDDEN_KEY = 'devdy:radarHidden'
// Per-project done lists of earlier versions, superseded by the shared stages.
const LEGACY_KEYS = ['devdy:radarDoneStatuses', 'devdy:radarQaDoneStatuses']
// Snapshots newer than this are served as-is with no network call at all.
const REVALIDATE_MS = 5 * 60 * 1000
// Each project already fetches its repos + board in parallel on the Rust side;
// cap how many projects hit GitHub at once.
const CONCURRENCY = 3

function readPersisted(projectId: string): ProjectBoardState | null {
  try {
    const raw = localStorage.getItem(PERSIST_PREFIX + projectId)
    if (!raw) return null
    const parsed = JSON.parse(raw) as ProjectBoardState
    return parsed?.board?.milestones ? parsed : null
  } catch {
    return null
  }
}

function writePersisted(projectId: string, state: ProjectBoardState) {
  try {
    localStorage.setItem(PERSIST_PREFIX + projectId, JSON.stringify(state))
  } catch {
    // Quota exceeded / serialization issue — persistence is best-effort.
  }
}

function readThresholds(): RadarThresholds {
  try {
    const parsed = JSON.parse(localStorage.getItem(THRESHOLDS_KEY) ?? 'null') as Partial<RadarThresholds> | null
    return { ...DEFAULT_THRESHOLDS, ...(parsed ?? {}) }
  } catch {
    return { ...DEFAULT_THRESHOLDS }
  }
}

function readStages(): StageMap {
  try {
    for (const k of LEGACY_KEYS) localStorage.removeItem(k)
    const parsed = JSON.parse(localStorage.getItem(STAGES_KEY) ?? 'null') as StageMap | null
    return parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? parsed : {}
  } catch {
    return {}
  }
}

function readLogins(key: string): string[] {
  try {
    const parsed = JSON.parse(localStorage.getItem(key) ?? 'null') as unknown
    return Array.isArray(parsed) ? parsed.filter((l): l is string => typeof l === 'string') : []
  } catch {
    return []
  }
}

function readTesters(): string[] {
  return readLogins(TESTERS_KEY)
}

/** People no longer followed: lowercased logins, `null` = the unassigned bucket. */
function readHidden(): (string | null)[] {
  try {
    const parsed = JSON.parse(localStorage.getItem(HIDDEN_KEY) ?? 'null') as unknown
    return Array.isArray(parsed) ? parsed.filter((l): l is string | null => typeof l === 'string' || l === null) : []
  } catch {
    return []
  }
}

function persist(key: string, value: unknown) {
  try { localStorage.setItem(key, JSON.stringify(value)) } catch { /* best-effort */ }
}

export const useDeliveryRadarStore = defineStore('deliveryRadar', () => {
  const boards = ref<Record<string, ProjectBoardState>>({})
  const errors = ref<Record<string, string>>({})
  const loading = ref<Set<string>>(new Set())
  const thresholds = ref<RadarThresholds>(readThresholds())
  // Stage the user picked per board status (lowercased name), shared by every
  // project; a status absent here uses `defaultStage`.
  const stages = ref<StageMap>(readStages())
  // GitHub logins (lowercased) of the testers; every other assignee is a developer.
  const testers = ref<string[]>(readTesters())
  // People no longer followed (see `readHidden`): their work drops out of the radar.
  const hidden = ref<(string | null)[]>(readHidden())

  watch(thresholds, (v) => persist(THRESHOLDS_KEY, v), { deep: true })
  // The radar window and the main window share these settings
  // through localStorage; follow the other window's edits.
  try {
    window.addEventListener('storage', (e) => {
      if (e.key === THRESHOLDS_KEY) thresholds.value = readThresholds()
      else if (e.key === STAGES_KEY) stages.value = readStages()
      else if (e.key === TESTERS_KEY) testers.value = readTesters()
      else if (e.key === HIDDEN_KEY) hidden.value = readHidden()
    })
  } catch {
    /* no window (tests) */
  }
  watch(stages, (v) => persist(STAGES_KEY, v), { deep: true })
  watch(testers, (v) => persist(TESTERS_KEY, v), { deep: true })
  watch(hidden, (v) => persist(HIDDEN_KEY, v), { deep: true })
  const hiddenLogins = computed(() => hidden.value.filter((l): l is string => l !== null))
  const hideUnassigned = computed(() => hidden.value.includes(null))
  // Mirrored to the app DB so the built-in MCP radar tools classify the same way.
  // The DB copy is also where a Remote Control edit lands: a window opening
  // takes it over its own (older) copy first, then follows later edits
  // (`radar:settings-changed`), so the mirror never writes a stale copy back.
  let mirroring = false
  function mirror() {
    if (!mirroring) return
    invoke('set_radar_settings', {
      settings: {
        thresholds: thresholds.value, stages: stages.value, testers: testers.value,
        hidden: hiddenLogins.value, hideUnassigned: hideUnassigned.value,
      },
    }).catch(() => {})
  }
  watch([thresholds, stages, testers, hiddenLogins, hideUnassigned], mirror, { deep: true })

  /** Take settings saved elsewhere (`{thresholds, stages, testers, hidden, hideUnassigned}`). */
  function applySaved(raw: unknown) {
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return
    const v = raw as Record<string, unknown>
    if (v.thresholds && typeof v.thresholds === 'object') thresholds.value = { ...DEFAULT_THRESHOLDS, ...(v.thresholds as Partial<RadarThresholds>) }
    if (v.stages && typeof v.stages === 'object' && !Array.isArray(v.stages)) stages.value = { ...(v.stages as StageMap) }
    if (Array.isArray(v.testers)) testers.value = v.testers.filter((l): l is string => typeof l === 'string')
    if (Array.isArray(v.hidden)) {
      const logins = v.hidden.filter((l): l is string => typeof l === 'string')
      hidden.value = v.hideUnassigned === true ? [...logins, null] : logins
    }
  }
  invoke<unknown>('get_radar_settings')
    .then(applySaved)
    .catch(() => {}) // outside the Tauri shell / an older backend: this window's copy
    .finally(() => {
      mirroring = true
      mirror()
    })
  listen<unknown>('radar:settings-changed', (e) => applySaved(e.payload)).catch(() => {})

  const doneRules = computed<DoneRules>(() => ({
    stages: stages.value, testers: testers.value, hidden: hiddenLogins.value, hideUnassigned: hideUnassigned.value,
  }))

  /** Overrides keyed by status name; anything not listed falls back to the default. */
  function setStages(next: Record<string, RadarStage>) {
    stages.value = normalizeStages(next)
  }

  function roleOf(login: string): RadarRole {
    return roleIn(testers.value, login)
  }

  /** Is this login (`null` = unassigned issues) left out of the radar? */
  function isHidden(login: string | null): boolean {
    return hidden.value.includes(login === null ? null : login.toLowerCase())
  }

  function setHidden(login: string | null, off: boolean) {
    hidden.value = withHidden(hidden.value, login, off)
  }

  function setTesters(logins: string[]) {
    testers.value = normalizeTesters(logins)
  }

  const boardsById = computed(() => {
    const out: Record<string, MilestoneBoard> = {}
    for (const [id, st] of Object.entries(boards.value)) out[id] = st.board
    return out
  })

  /** Every assignee seen on the given projects' issues (for the role picker). */
  function assigneesFor(projectIds: string[]): string[] {
    return assigneesOf(boardsById.value, projectIds)
  }

  /** The projects' board statuses merged by name (lib/radarSettings `statusOptionsOf`). */
  function statusOptionsFor(projectIds: string[]): StatusOptionInfo[] {
    return statusOptionsOf(boardsById.value, projectIds)
  }

  function setLoading(projectId: string, on: boolean) {
    const next = new Set(loading.value)
    if (on) next.add(projectId)
    else next.delete(projectId)
    loading.value = next
  }

  /** Paint every cached snapshot not shown yet, before any network call. */
  function hydrate(projectIds: string[]) {
    let next: Record<string, ProjectBoardState> | null = null
    for (const id of projectIds) {
      if (boards.value[id]) continue
      const state = readPersisted(id)
      if (state) (next ??= { ...boards.value })[id] = state
    }
    if (next) boards.value = next
  }

  function isFresh(projectId: string): boolean {
    const state = boards.value[projectId]
    return !!state && Date.now() - state.savedAt < REVALIDATE_MS
  }

  async function refreshOne(projectId: string) {
    setLoading(projectId, true)
    try {
      const board = await invoke<MilestoneBoard>('list_milestone_board', { projectId })
      const state = { board, savedAt: Date.now() }
      boards.value = { ...boards.value, [projectId]: state }
      writePersisted(projectId, state)
      if (projectId in errors.value) {
        const rest = { ...errors.value }
        delete rest[projectId]
        errors.value = rest
      }
    } catch (e) {
      // Keep the cached board on screen; the error is shown next to it.
      errors.value = { ...errors.value, [projectId]: String(e) }
    } finally {
      setLoading(projectId, false)
    }
  }

  /** Load every project (cache first); `force` (Refresh button) always refetches. */
  /**
   * Take the app DB's snapshot (`radar_snapshots`) of each project when it is
   * newer than this window's cache: boards fetched by another window or by an
   * MCP refresh then show here without a GitHub call.
   */
  async function hydrateFromDb(projectIds: string[]) {
    if (!projectIds.length) return
    let snaps: { projectId: string, board: MilestoneBoard, savedAt: number }[]
    try {
      snaps = await invoke('list_radar_snapshots', { projectIds })
    } catch {
      return // outside the Tauri shell / old backend: localStorage only
    }
    let next: Record<string, ProjectBoardState> | null = null
    for (const snap of snaps) {
      if (!snap.board?.milestones) continue
      const cur = (next ?? boards.value)[snap.projectId]
      if (cur && cur.savedAt >= snap.savedAt) continue
      const state = { board: snap.board, savedAt: snap.savedAt }
      ;(next ??= { ...boards.value })[snap.projectId] = state
      writePersisted(snap.projectId, state)
    }
    if (next) boards.value = next
  }

  async function refresh(projectIds: string[], opts: { force?: boolean } = {}) {
    // Every cached project shows at once — not only when its turn in the
    // (concurrency-capped) fetch queue comes.
    hydrate(projectIds)
    if (!opts.force) await hydrateFromDb(projectIds)
    const queue = projectIds.filter((id) => opts.force || !isFresh(id))
    const worker = async () => {
      for (let id = queue.shift(); id; id = queue.shift()) await refreshOne(id)
    }
    await Promise.all(Array.from({ length: Math.min(CONCURRENCY, queue.length) }, worker))
  }

  /** Open issues of the given projects, tagged with their project. */
  function issuesFor(projects: { id: string, name: string }[]): RadarIssue[] {
    const out: RadarIssue[] = []
    for (const p of projects) {
      for (const g of boards.value[p.id]?.board.milestones ?? []) {
        for (const issue of g.issues) out.push({ ...issue, projectId: p.id, projectName: p.name })
      }
    }
    return out
  }

  /** Milestone groups of each given project (that has a board loaded). */
  function milestonesFor(projects: { id: string, name: string }[]): { project: { id: string, name: string }, milestones: RadarMilestoneGroup[] }[] {
    return projects
      .filter((p) => boards.value[p.id])
      .map((p) => ({ project: p, milestones: boards.value[p.id].board.milestones }))
  }

  /** Oldest snapshot among the loaded projects (what "updated …" should show). */
  function oldestSavedAt(projectIds: string[]): number | null {
    const times = projectIds.map((id) => boards.value[id]?.savedAt).filter((t): t is number => !!t)
    return times.length ? Math.min(...times) : null
  }

  const isLoading = computed(() => loading.value.size > 0)

  return {
    boards, errors, loading, isLoading, thresholds, stages, testers, hidden, doneRules,
    refresh, issuesFor, milestonesFor, oldestSavedAt, setStages, statusOptionsFor, roleOf, setTesters, assigneesFor, isHidden, setHidden,
  }
})
