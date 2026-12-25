// Device pull sync: wire types + pure helpers for the Sync dialog. Mirrors the
// `device_sync_*` commands: pull from another online Devdy, compare item by item
// with this machine and the last sync (`device_sync_analyze`), let the user pick
// a side for each conflict, then apply only that (`device_sync_apply`); every
// applied sync can be undone for a while (`device_sync_history` / `_undo`).

export interface SyncDevice {
  deviceId: string
  alias: string
  appVersion: string
}

export const SYNC_CATEGORY_KEYS = [
  'todos', 'notes', 'secretNotes', 'slackThreads', 'skillsRules',
  'projects', 'settings', 'mcpServers', 'vpsServers', 'accounts',
] as const

export type SyncCategory = (typeof SYNC_CATEGORY_KEYS)[number]
/** Ticked categories. */
export type SyncCategories = Record<SyncCategory, boolean>

export interface SyncCounts {
  /** New here, from the other machine. */
  created: number
  /** Taken from the other machine over an unchanged local copy. */
  updated: number
  unchanged: number
  deleted: number
  /** Deleted here and not re-created, project not here, or edited meanwhile. */
  skipped: number
  /** Changed only here: kept. */
  kept: number
  /** Conflicts resolved with the other machine's / this machine's copy. */
  resolvedA: number
  resolvedB: number
  /** Written, but not fully like the other machine's copy; the next sync asks again. */
  partial: number
  /** Could not be written (see the warnings). */
  failed: number
}

export interface SyncReport {
  counts: Record<string, Partial<SyncCounts>>
  warnings: SyncWarning[]
  /** Undo history entry of this sync; null when nothing was written. */
  historyId?: string | null
}

/**
 * One report line as `code` + `params` (i18n `deviceSync.warnings.<code>`). Codes:
 * `project_folder_missing` {project, path}, `link_target_missing` {project, kind, name},
 * `link_failed` {project, name, error}, `project_failed` {project, error},
 * `item_failed` {section, name, error}, `project_sync_failed` {section, name, detail},
 * `delete_failed` {section, name, error}, `changed_meanwhile` {section, name},
 * `undo_edited_since` / `undo_later_sync` / `undo_has_links` / `undo_secret_missing` /
 * `undo_partial` / `item_partial` / `dependencies_changed` / `undo_aws_profile_left` / `undo_secret_left` /
 * `undo_not_exact` {section, name}, `undo_link_kept_newer` {section, name, error}, `history_failed` / `undo_link_failed` {section, name, error}, `aws_profile_added` {profile, account, url},
 * `aws_keys_added` {profile, account}, `aws_profile_conflict` {profile, section}, `aws_profile_failed` {profile, error},
 * `aws_profile_ready` / `aws_profile_updated` / `aws_profile_not_carried` {profile, account}, `aws_profile_renamed` {profile, from, account},
 * `azure_login_needed` / `claude_login_needed` {account, id}, `cloudflare_login_needed` {account, id},
 * `item_partial_final` {section, name}, `vault_password_not_undone` {}, `vps_key_missing` {label}, `other` {message}.
 */
export interface SyncWarning {
  code: string
  params: Record<string, string>
}

export type SyncWarningGroup = 'folders' | 'links' | 'leftAlone' | 'problems' | 'login' | 'ready'

const WARNING_GROUP: Record<string, SyncWarningGroup> = {
  aws_profile_added: 'login',
  aws_keys_added: 'ready',
  aws_profile_ready: 'ready',
  aws_profile_updated: 'ready',
  aws_profile_renamed: 'ready',
  azure_login_needed: 'login',
  cloudflare_login_needed: 'login',
  claude_login_needed: 'login',
  codex_login_needed: 'login',
  project_folder_missing: 'folders',
  link_target_missing: 'links',
  link_failed: 'links',
  changed_meanwhile: 'leftAlone',
  undo_edited_since: 'leftAlone',
  undo_later_sync: 'leftAlone',
  undo_has_links: 'leftAlone',
  dependencies_changed: 'leftAlone',
  undo_needs_attention: 'leftAlone',
  changed_after_write: 'leftAlone',
  vault_password_not_undone: 'leftAlone',
}

const WARNING_GROUP_ORDER: SyncWarningGroup[] = ['problems', 'login', 'ready', 'folders', 'links', 'leftAlone']

/** Warnings shown per group before "show N more". */
export const WARNING_PREVIEW = 3

/** A plain string (older report shape) reads as an `other` warning. */
export function normalizeWarning(w: SyncWarning | string): SyncWarning {
  if (typeof w === 'string') return { code: 'other', params: { message: w } }
  return { code: w.code || 'other', params: w.params ?? {} }
}

/**
 * Warnings by group, real problems first, then accounts to log in to, accounts set up, folder notes, missing link targets and
 * items left alone; empty groups dropped, order inside a group kept. Exact repeats are dropped.
 */
export function groupWarnings(warnings: (SyncWarning | string)[]): { group: SyncWarningGroup, items: SyncWarning[] }[] {
  const seen = new Set<string>()
  const byGroup = new Map<SyncWarningGroup, SyncWarning[]>()
  for (const raw of warnings ?? []) {
    const w = normalizeWarning(raw)
    const key = JSON.stringify([w.code, Object.entries(w.params).sort()])
    if (seen.has(key)) continue
    seen.add(key)
    const group = WARNING_GROUP[w.code] ?? 'problems'
    byGroup.set(group, [...(byGroup.get(group) ?? []), w])
  }
  return WARNING_GROUP_ORDER.filter(g => byGroup.has(g)).map(group => ({ group, items: byGroup.get(group)! }))
}

/** The login a report line offers: a stable `key` for its button state and the command to run. */
export interface SyncLogin {
  key: string
  command: string
  args: Record<string, string>
}

/** Login for an account the pull left signed out here (AWS profile, Azure, Cloudflare, Claude), else `null`. */
export function loginFor(w: SyncWarning): SyncLogin | null {
  const p = w.params
  if (w.code === 'aws_profile_added' && p.profile)
    return { key: `aws:${p.profile}`, command: 'aws_sso_login_profile', args: { profileName: p.profile } }
  if (w.code === 'azure_login_needed' && p.id)
    return { key: `azure:${p.id}`, command: 'azure_login', args: { id: p.id } }
  // The report names no scope: re-login with the narrowest preset (the user
  // can sign in wider from Settings → Cloudflare).
  if (w.code === 'cloudflare_login_needed' && p.id)
    return { key: `cloudflare:${p.id}`, command: 'cloudflare_login', args: { id: p.id, scopePreset: 'read' } }
  if (w.code === 'claude_login_needed' && p.id)
    return { key: `claude:${p.id}`, command: 'login_claude_account', args: { id: p.id } }
  if (w.code === 'codex_login_needed' && p.id)
    return { key: `codex:${p.id}`, command: 'login_codex_account', args: { id: p.id } }
  return null
}

export type SyncPhase = 'connecting' | 'auth' | 'downloading' | 'analyzing' | 'applying' | 'done'

export interface SyncProgress {
  phase: SyncPhase
  received: number
  total: number
}

/** Tauri event `{ frozen: boolean }`: a device sync holds the write freeze (all writes wait). */
export const DEVICE_SYNC_FREEZE = 'device-sync-freeze'

/** Tauri event carrying `SyncProgress` while a pull runs. */
export const DEVICE_SYNC_PROGRESS = 'device-sync-progress'

/** The steps of an analysis (the pull), in order. */
export const SYNC_PHASES: SyncPhase[] = ['connecting', 'auth', 'downloading', 'analyzing', 'done']

/** Every category ticked: the dialog's starting state. */
export function defaultCategories(): SyncCategories {
  return Object.fromEntries(SYNC_CATEGORY_KEYS.map(k => [k, true])) as SyncCategories
}

/** Machine-local "carry personal SSH keys (~/.ssh) of VPS servers" choice; on unless set to "false". */
export function carrySshKeysFrom(settings: { device_sync_carry_ssh_keys?: string } | null | undefined): boolean {
  return settings?.device_sync_carry_ssh_keys !== 'false'
}

export function selectedCategories(c: SyncCategories): SyncCategory[] {
  return SYNC_CATEGORY_KEYS.filter(k => c[k])
}

/** Error codes the `device_sync_*` commands return as plain strings (i18n `deviceSync.errors.<code>`). */
export const SYNC_ERROR_CODES = [
  'wrong_password', 'device_offline', 'rate_limited', 'checksum_mismatch', 'timeout',
  'device_disconnected', 'source_failed', 'bad_request', 'bundle_too_large', 'bundle_corrupt',
  'bundle_unsupported_version', 'protocol_error',
  'relay_not_configured', 'relay_unreachable', 'relay_auth_failed', 'relay_unsupported', 'busy',
  'saved_password_rejected', 'password_required', 'plan_expired',
  'history_not_found', 'history_already_undone', 'sync_in_progress',
] as const

export type SyncErrorCode = (typeof SYNC_ERROR_CODES)[number]

/** The known code of a command error, or `null` (then the error is shown verbatim). */
export function syncErrorCode(err: unknown): SyncErrorCode | null {
  const s = String(err ?? '').trim()
  return (SYNC_ERROR_CODES as readonly string[]).includes(s) ? (s as SyncErrorCode) : null
}

/** Codes after which the picked device may be gone: the device list is refreshed. */
export function isDeviceGone(code: SyncErrorCode | null): boolean {
  return code === 'device_offline' || code === 'device_disconnected'
}

/** Display name of a device; the alias may be empty. */
export function deviceLabel(d: Pick<SyncDevice, 'alias' | 'deviceId'>): string {
  return d.alias.trim() || `Devdy · ${d.deviceId.slice(0, 8)}`
}

/**
 * Display names for a device list, by device id. Devices sharing a name get their short
 * id appended (`macbook · a1b2c3d4`) so the user can tell them apart.
 */
export function deviceLabels(devices: Pick<SyncDevice, 'alias' | 'deviceId'>[]): Record<string, string> {
  const count = new Map<string, number>()
  for (const d of devices) {
    const l = deviceLabel(d)
    count.set(l, (count.get(l) ?? 0) + 1)
  }
  return Object.fromEntries(devices.map((d) => {
    const l = deviceLabel(d)
    return [d.deviceId, (count.get(l) ?? 0) > 1 && d.alias.trim() ? `${l} · ${d.deviceId.slice(0, 8)}` : l]
  }))
}

/** Categories as the dialog groups them (i18n `deviceSync.groups.<key>`). */
export const SYNC_GROUPS: { key: 'work' | 'library' | 'config', items: SyncCategory[] }[] = [
  { key: 'work', items: ['todos', 'notes', 'secretNotes', 'slackThreads'] },
  { key: 'library', items: ['skillsRules', 'projects'] },
  { key: 'config', items: ['settings', 'mcpServers', 'vpsServers', 'accounts'] },
]

/** Group checkbox state: every item ticked, none, or `mixed`. */
export function groupState(c: SyncCategories, items: readonly SyncCategory[]): boolean | 'mixed' {
  const on = items.filter(k => c[k]).length
  return on === items.length ? true : on === 0 ? false : 'mixed'
}

/** The last successful pull on this device (`device_sync_last`). */
export interface LastSync {
  at: string
  sourceDeviceId: string
  sourceAlias: string
  categories: number
  created: number
  updated: number
  deleted: number
}

/** 0–100 for the progress bar; download progress only counts once the size is known. */
export function progressPercent(p: SyncProgress | null): number {
  if (!p) return 0
  if (p.phase === 'done') return 100
  if (p.phase === 'downloading' && p.total > 0) {
    return Math.min(100, Math.max(0, Math.round((p.received / p.total) * 100)))
  }
  return p.phase === 'analyzing' || p.phase === 'applying' ? 100 : 0
}

export interface SyncReportRow {
  key: string
  counts: SyncCounts
}

const EMPTY_COUNTS: SyncCounts = {
  created: 0, updated: 0, unchanged: 0, deleted: 0, skipped: 0, kept: 0, resolvedA: 0, resolvedB: 0, partial: 0, failed: 0,
}

/**
 * Report rows in a stable order: the category order first, then any extra keys the
 * backend reports (finer sections such as `skills` / `githubAccounts`) alphabetically.
 * Missing numbers default to 0.
 */
export function reportRows(report: SyncReport): SyncReportRow[] {
  const known = new Set<string>(SYNC_CATEGORY_KEYS)
  const keys = Object.keys(report.counts ?? {})
  const ordered = [
    ...SYNC_CATEGORY_KEYS.filter(k => keys.includes(k)),
    ...keys.filter(k => !known.has(k)).sort(),
  ]
  return ordered.map(key => ({ key, counts: { ...EMPTY_COUNTS, ...report.counts[key] } }))
}

/** How far back `at` is from `now`, for "today 14:32" / "yesterday 14:32" / a date. */
export function syncDay(at: string, now: Date = new Date()): 'today' | 'yesterday' | 'earlier' | null {
  const d = new Date(at)
  if (Number.isNaN(d.getTime())) return null
  const start = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime()
  if (d.getTime() >= start) return 'today'
  if (d.getTime() >= start - 86_400_000) return 'yesterday'
  return 'earlier'
}

/** The report columns shown in the result table: Same is never a column. */
export const REPORT_COLUMNS = ['created', 'updated', 'kept', 'deleted', 'skipped', 'resolvedA', 'resolvedB', 'partial', 'failed'] as const
export type ReportColumn = (typeof REPORT_COLUMNS)[number]

/**
 * The compact result table: rows where something happened, the columns that are not
 * all zero there, and how many rows were left out because nothing changed in them.
 */
export function compactReport(report: SyncReport): { rows: SyncReportRow[], columns: ReportColumn[], hidden: number } {
  const all = reportRows(report)
  const rows = all.filter(r => REPORT_COLUMNS.some(c => r.counts[c] > 0))
  const columns = REPORT_COLUMNS.filter(c => rows.some(r => r.counts[c] > 0))
  return { rows, columns, hidden: all.length - rows.length }
}

/** Account kinds whose sign-in does not travel: they need a new login once synced. */
const RELOGIN_SECTIONS = ['claudeAccounts', 'awsAccounts', 'azureAccounts', 'cloudflareAccounts']

/** Whether the pull added or updated an account that needs signing in again here. */
export function needsRelogin(report: SyncReport): boolean {
  return RELOGIN_SECTIONS.some((k) => {
    const c = report.counts?.[k]
    return !!c && ((c.created ?? 0) > 0 || (c.updated ?? 0) > 0 || (c.resolvedA ?? 0) > 0)
  })
}

export function reportTotals(report: SyncReport): SyncCounts {
  const total = { ...EMPTY_COUNTS }
  for (const row of reportRows(report)) {
    for (const k of Object.keys(total) as (keyof SyncCounts)[]) total[k] += row.counts[k] || 0
  }
  return total
}

// ---- Analysis, conflicts, history ---------------------------------------------

/** Which copy a conflict keeps: `a` the other machine's, `b` this machine's. */
export type SyncSide = 'a' | 'b'

export type ConflictReason =
  | 'both_changed'
  | 'deleted_there'
  | 'deleted_here'
  | 'first_sync'
  | 'breaks_local'
  | 'missing_here'

/** What the analysis plans for one category (`device_sync_analyze`). */
export interface CategoryPlan {
  category: string
  create: number
  take: number
  delete: number
  /** Changed only here: kept. */
  keep: number
  unchanged: number
  /** Deleted here, unchanged there, and kept deleted at an earlier sync: not re-created. */
  stayDeleted: number
  conflicts: number
}

/** One side of a conflict: the synced fields as text (never a secret). */
export interface ConflictSide {
  fields: Record<string, string>
  updatedAt?: string | null
}

export interface SyncConflict {
  /** `kind/key`: the key of `choices` in `device_sync_apply`. */
  id: string
  kind: string
  category: string
  key: string
  label: string
  reason: ConflictReason
  /** null: deleted (or never there) on that side. */
  a: ConflictSide | null
  b: ConflictSide | null
  changed: string[]
  suggested: SyncSide
  secret: boolean
  secretDiffers: boolean
  /** What deleting it here would also change (group memberships, project links). */
  impact: SyncImpact[]
}

export interface SyncImpact {
  /** `sessions`: `name` is how many sessions are linked. */
  kind: 'skillGroup' | 'ruleGroup' | 'project' | 'sessions' | string
  name: string
}

/** Impacts grouped by kind, names sorted: `[{ kind: 'project', names: ['pms', 'shop'] }]`. */
/** An impact kind without its own label (a table added later): its words, e.g. `deployPlaybooks` → "deploy playbooks". */
export function impactKindWords(kind: string): string {
  return kind.replace(/([a-z0-9])([A-Z])/g, '$1 $2').replace(/_/g, ' ').toLowerCase()
}

export function impactGroups(impact: SyncImpact[] | undefined): { kind: string, names: string[] }[] {
  const map = new Map<string, string[]>()
  for (const i of impact ?? []) map.set(i.kind, [...(map.get(i.kind) ?? []), i.name])
  return [...map.keys()].sort().map(kind => ({ kind, names: [...new Set(map.get(kind))].sort() }))
}

export interface PlanSummary {
  planId: string
  sourceDeviceId: string
  sourceAlias: string
  firstSync: boolean
  categories: CategoryPlan[]
  /** Ticked here but not sent by the other machine (older Devdy): nothing of it changes. */
  notSent: string[]
  conflicts: SyncConflict[]
  /** The other machine's projects and the local project each applies to (older Devdy: absent). */
  projects?: ProjectMatch[]
  /** This machine's projects, to pick from. */
  localProjects?: LocalProjectRef[]
}

/**
 * How a source project matched a local one (`device_sync::project_match`): a remembered
 * mapping, the only local project sharing a repo, or the same name; or why it didn't.
 */
export type ProjectMatchStatus =
  | 'mapped' | 'repo' | 'name' | 'skipped'
  | 'ambiguous' | 'nameConflict' | 'duplicate' | 'unmatched'
  /** Not on this machine (or chosen so): the sync creates it here. */
  | 'create'

export interface LocalProjectRef {
  id: string
  name: string
}

export interface ProjectMatch {
  /** What `device_sync_match_project` takes. */
  sourceKey: string
  sourceName: string
  repoKeys: string[]
  status: ProjectMatchStatus
  /** The local project it applies to (`mapped` / `repo` / `name`). */
  id?: string
  localName?: string | null
  /** Local projects to suggest first (ambiguous / name conflict / duplicate). */
  candidates: LocalProjectRef[]
  /** Remembered from an earlier sync, or chosen in this dialog. */
  remembered: boolean
  /** Notes / todos / Slack threads of the sync in that project. */
  items: number
  /** The other machine sent the project itself: it can be created here (older Devdy: absent). */
  canCreate?: boolean
}

/** `device_sync_match_project`'s value for "don't apply to any project". */
export const PROJECT_SKIP = ''

/** `device_sync_match_project`'s value for "create it on this machine". */
export const PROJECT_CREATE = '__create__'

/** The source project needs the user's pick before its items attach to a project. */
export function projectNeedsChoice(m: Pick<ProjectMatch, 'status'>): boolean {
  return m.status === 'ambiguous' || m.status === 'nameConflict' || m.status === 'duplicate' || m.status === 'unmatched'
}

/**
 * The projects the review step shows: the ones that need a pick, then the matched / skipped
 * ones (folded). An unmatched project nothing of this sync belongs to (no item, Projects not
 * synced) is left out of `ask`: there is nothing to attach.
 */
export function projectGroups(plan: Pick<PlanSummary, 'projects' | 'categories'>): { ask: ProjectMatch[], matched: ProjectMatch[] } {
  const projectsSynced = (plan.categories ?? []).some(c => c.category === 'projects')
  const ask: ProjectMatch[] = []
  const matched: ProjectMatch[] = []
  for (const m of plan.projects ?? []) {
    // Created here: listed with the ones to look at, but never forces the review step.
    if (m.status === 'create') ask.push(m)
    else if (!projectNeedsChoice(m)) matched.push(m)
    else if (m.status !== 'unmatched' || m.items > 0 || projectsSynced) ask.push(m)
  }
  return { ask, matched }
}

/**
 * Projects still unresolved at "Apply" (ambiguous, name conflict, duplicate): their items keep
 * their current local project and their project settings aren't applied.
 */
export function unresolvedProjects(plan: Pick<PlanSummary, 'projects'>): ProjectMatch[] {
  return (plan.projects ?? []).filter(m => m.status === 'ambiguous' || m.status === 'nameConflict' || m.status === 'duplicate')
}

/** The review step is needed: conflicts, or a project to pick. */
export function needsReview(plan: Pick<PlanSummary, 'conflicts' | 'projects' | 'categories'>): boolean {
  return plan.conflicts.length > 0 || projectGroups(plan).ask.some(m => m.status !== 'unmatched' && m.status !== 'create')
}

/** The select's value for a project: the local id it applies to, create, or skip. */
export function projectChoiceValue(m: Pick<ProjectMatch, 'status' | 'id'>): string {
  if (m.status === 'create') return PROJECT_CREATE
  return m.status === 'mapped' || m.status === 'repo' || m.status === 'name' ? m.id ?? PROJECT_SKIP : PROJECT_SKIP
}

/**
 * Options of a project's select: skip, "create here" (`create` label, when the other machine sent
 * the project), its candidates, then every other local project (by name).
 */
export function projectChoiceOptions(
  m: Pick<ProjectMatch, 'candidates' | 'canCreate'>,
  locals: LocalProjectRef[],
  skip: string,
  create?: string,
): { value: string, label: string }[] {
  const first = new Set(m.candidates.map(c => c.id))
  return [
    { value: PROJECT_SKIP, label: skip },
    ...(m.canCreate && create ? [{ value: PROJECT_CREATE, label: create }] : []),
    ...m.candidates.map(c => ({ value: c.id, label: c.name })),
    ...locals.filter(l => !first.has(l.id)).map(l => ({ value: l.id, label: l.name })),
  ]
}

/**
 * The side a conflict takes when nothing was chosen: its suggestion, else the other machine's
 * copy (a pull makes this machine like the source; what it replaces stays undoable).
 */
export function defaultSide(c: Pick<SyncConflict, 'suggested'>): SyncSide {
  return c.suggested === 'b' ? 'b' : 'a'
}

/** Conflict choices kept across a re-analysis: only ids still in conflict, new ones suggested. */
export function carryChoices(prev: Record<string, SyncSide>, conflicts: SyncConflict[]): Record<string, SyncSide> {
  return Object.fromEntries(conflicts.map(c => [c.id, prev[c.id] ?? defaultSide(c)]))
}

/** One applied sync that can be undone (`device_sync_history`). */
export interface SyncHistoryEntry {
  id: string
  sourceDeviceId: string
  sourceAlias: string
  at: string
  summary: SyncCounts
  items: number
  undoneAt?: string | null
  /** Items an interrupted sync left in an unexpected state: not undone automatically. */
  attention?: number
}

export interface UndoReport {
  restored: number
  /** Put back, but not exactly (see the warnings). */
  partial: number
  removed: number
  skipped: number
  warnings: SyncWarning[]
}

/** The planned actions shown before applying, in display order. */
export const PLAN_COLUMNS = ['create', 'take', 'delete', 'keep', 'stayDeleted', 'conflicts'] as const
export type PlanColumn = (typeof PLAN_COLUMNS)[number]

/** Totals of a plan over every category. */
export function planTotals(plan: Pick<PlanSummary, 'categories'>): Record<PlanColumn | 'unchanged', number> {
  const t = { create: 0, take: 0, delete: 0, keep: 0, stayDeleted: 0, conflicts: 0, unchanged: 0 }
  for (const c of plan.categories ?? []) {
    for (const k of Object.keys(t) as (keyof typeof t)[]) t[k] += c[k] || 0
  }
  return t
}

/** Every conflict on its suggested side: the conflict step's starting state. */
export function initialChoices(conflicts: SyncConflict[]): Record<string, SyncSide> {
  return Object.fromEntries(conflicts.map(c => [c.id, defaultSide(c)]))
}

/** `choices` with every conflict of `category` set to `side`. */
export function chooseCategory(
  choices: Record<string, SyncSide>,
  conflicts: SyncConflict[],
  category: string,
  side: SyncSide,
): Record<string, SyncSide> {
  const next = { ...choices }
  for (const c of conflicts) if (c.category === category) next[c.id] = side
  return next
}

/** How many conflicts take each side; a conflict without a choice takes its default side. */
export function choiceCounts(choices: Record<string, SyncSide>, conflicts: SyncConflict[]): Record<SyncSide, number> {
  const out = { a: 0, b: 0 }
  for (const c of conflicts) out[choices[c.id] ?? defaultSide(c)]++
  return out
}

/** Conflicts grouped by category, in the dialog's category order (unknown ones last). */
export function conflictsByCategory(conflicts: SyncConflict[]): { category: string, items: SyncConflict[] }[] {
  const order = (k: string) => {
    const i = (SYNC_CATEGORY_KEYS as readonly string[]).indexOf(k)
    return i < 0 ? SYNC_CATEGORY_KEYS.length : i
  }
  const map = new Map<string, SyncConflict[]>()
  for (const c of conflicts) map.set(c.category, [...(map.get(c.category) ?? []), c])
  return [...map.keys()]
    .sort((x, y) => order(x) - order(y) || x.localeCompare(y))
    .map(category => ({ category, items: map.get(category)! }))
}

/** Field names of a conflict, the changed ones first, each list sorted. */
export function conflictFields(c: Pick<SyncConflict, 'a' | 'b' | 'changed'>): { changed: string[], same: string[] } {
  const all = new Set([...Object.keys(c.a?.fields ?? {}), ...Object.keys(c.b?.fields ?? {})])
  const changed = [...new Set(c.changed)].filter(k => all.has(k)).sort()
  const same = [...all].filter(k => !changed.includes(k)).sort()
  return { changed, same }
}

/** Fields shown as a line diff rather than side by side (long text). */
export function isTextField(field: string, a = '', b = ''): boolean {
  return ['content', 'text', 'SKILL.md'].includes(field) || a.includes('\n') || b.includes('\n') || a.length + b.length > 160
}

export type DiffOp = 'same' | 'del' | 'add'
export interface DiffLine { op: DiffOp, text: string }

/** Above this many line pairs the diff falls back to "all removed, all added". */
const DIFF_MAX_CELLS = 250_000

/**
 * Line diff of `a` (the other machine) → `b` (this machine): `del` lines only in `a`, `add`
 * lines only in `b`, by longest common subsequence. Huge inputs fall back to a plain replace.
 */
export function lineDiff(a: string, b: string): DiffLine[] {
  const x = a === '' ? [] : a.split('\n')
  const y = b === '' ? [] : b.split('\n')
  // Common head and tail first: most edits are local.
  let head = 0
  while (head < x.length && head < y.length && x[head] === y[head]) head++
  let tail = 0
  while (tail < x.length - head && tail < y.length - head && x[x.length - 1 - tail] === y[y.length - 1 - tail]) tail++
  const xs = x.slice(head, x.length - tail)
  const ys = y.slice(head, y.length - tail)
  const out: DiffLine[] = x.slice(0, head).map(text => ({ op: 'same', text }))
  if (xs.length * ys.length > DIFF_MAX_CELLS) {
    out.push(...xs.map(text => ({ op: 'del' as const, text })), ...ys.map(text => ({ op: 'add' as const, text })))
  } else {
    // lcs[i][j]: LCS length of xs[i..] and ys[j..].
    const lcs = Array.from({ length: xs.length + 1 }, () => new Array<number>(ys.length + 1).fill(0))
    for (let i = xs.length - 1; i >= 0; i--) {
      for (let j = ys.length - 1; j >= 0; j--) {
        lcs[i][j] = xs[i] === ys[j] ? lcs[i + 1][j + 1] + 1 : Math.max(lcs[i + 1][j], lcs[i][j + 1])
      }
    }
    let i = 0
    let j = 0
    while (i < xs.length || j < ys.length) {
      if (i < xs.length && j < ys.length && xs[i] === ys[j]) {
        out.push({ op: 'same', text: xs[i] })
        i++
        j++
      } else if (j < ys.length && (i >= xs.length || lcs[i][j + 1] > lcs[i + 1][j])) {
        out.push({ op: 'add', text: ys[j++] })
      } else {
        out.push({ op: 'del', text: xs[i++] })
      }
    }
  }
  out.push(...x.slice(x.length - tail).map(text => ({ op: 'same' as const, text })))
  return out
}

/** Whether a history entry can still be undone. */
export function canUndo(entry: Pick<SyncHistoryEntry, 'undoneAt' | 'items'>): boolean {
  return !entry.undoneAt && entry.items > 0
}
