// Device sync from the Remote Control web client (host feature `device_sync`): the browser
// makes the Host pull from another online Devdy desktop. Pure logic: the categories a browser
// may tick, which devices it can pick, the frames' narrowing, error codes and the step flow.
// Vue / Tauri / i18n-free so node:test can run it. The Host enforces every rule again.

import {
  SYNC_CATEGORY_KEYS,
  SYNC_ERROR_CODES,
  unresolvedProjects,
  type LastSync,
  type PlanSummary,
  type SyncCategories,
  type SyncCategory,
  type SyncPhase,
  type SyncProgress,
  type SyncReport,
} from './deviceSync.ts'

/** The categories a browser may pull (the Host refuses any other with `desktop_only`). */
export const WEB_SYNC_CATEGORIES = ['todos', 'notes', 'slackThreads', 'skillsRules', 'projects'] as const satisfies readonly SyncCategory[]

/** Pulled only from the desktop app: they decide what the Host executes, or carry secrets. */
export const DESKTOP_ONLY_SYNC_CATEGORIES = ['secretNotes', 'settings', 'mcpServers', 'vpsServers', 'accounts'] as const satisfies readonly SyncCategory[]

export function isWebSyncCategory(k: string): boolean {
  return (WEB_SYNC_CATEGORIES as readonly string[]).includes(k)
}

/** The web's starting state: every web category ticked, the desktop-only ones off. */
export function defaultWebCategories(): SyncCategories {
  return Object.fromEntries(SYNC_CATEGORY_KEYS.map(k => [k, isWebSyncCategory(k)])) as SyncCategories
}

/** The keys a `device_sync_analyze` sends: ticked web categories only, in category order. */
export function webCategoryKeys(c: SyncCategories): SyncCategory[] {
  return SYNC_CATEGORY_KEYS.filter(k => c[k] && isWebSyncCategory(k))
}

/** A device as the Host lists it: whether it remembers that device's key (never the key). */
export interface RemoteSyncDevice {
  deviceId: string
  alias: string
  appVersion: string
  hasSavedKey: boolean
}

/** A browser can only pull with a key the Host remembers: other devices are shown, not pickable. */
export function deviceSelectable(d: Pick<RemoteSyncDevice, 'hasSavedKey'>): boolean {
  return d.hasSavedKey
}

/** Codes only the web flow gets (on top of the desktop's `SYNC_ERROR_CODES`). */
export const REMOTE_SYNC_ERROR_CODES = [
  'desktop_only', 'project_match_required', 'sync_failed', 'connection_lost', 'not_found', 'malformed',
  'action_not_allowed', 'host_ack_timeout',
] as const

/**
 * The i18n key of a failure code: the desktop's own message when it has one
 * (`deviceSync.errors.<code>`), else the web's (`controller.deviceSync.errors.<code>`),
 * anything unknown as `sync_failed`. Never shows raw text.
 */
export function remoteSyncErrorKey(code: string | null | undefined): string {
  const c = (code ?? '').trim()
  if ((SYNC_ERROR_CODES as readonly string[]).includes(c)) return `deviceSync.errors.${c}`
  if ((REMOTE_SYNC_ERROR_CODES as readonly string[]).includes(c)) return `controller.deviceSync.errors.${c}`
  return 'controller.deviceSync.errors.sync_failed'
}

/**
 * Why the browser cannot apply a plan: a source project still needs a pick (ambiguous, name
 * conflict, duplicate), which only the desktop app offers. `null`: it can apply.
 */
export function applyBlock(plan: Pick<PlanSummary, 'projects'>): 'project_match_required' | null {
  return unresolvedProjects(plan).length > 0 ? 'project_match_required' : null
}

/** The steps of the web flow. */
export type RemoteSyncStep = 'devices' | 'categories' | 'analyzing' | 'review' | 'applying' | 'report'

/** Where a running step goes back to when it fails: the analysis to the categories, the apply to the review. */
export function stepAfterFailure(step: RemoteSyncStep): RemoteSyncStep {
  if (step === 'analyzing') return 'categories'
  if (step === 'applying') return 'review'
  return step
}

/**
 * Whether the Host still holds the plan after an apply failed with `code`: refused before it
 * was taken (busy, another sync's freeze, a project pick, a desktop-only category) — the user
 * can try again from the review. Anything else consumed or expired it: analyse again.
 */
export function planKeptAfterApplyFailure(code: string | null | undefined): boolean {
  return ['busy', 'sync_in_progress', 'project_match_required', 'desktop_only', 'connection_lost', 'in_flight']
    .includes((code ?? '').trim())
}

// ── Frames ──────────────────────────────────────────────────────────────────

export interface DeviceSyncDevicesFrame {
  kind: 'device_sync_devices'
  ok: boolean
  devices: RemoteSyncDevice[]
  last: LastSync | null
  error: string | null
}

export interface DeviceSyncProgressFrame {
  kind: 'device_sync_progress'
  request_id: string
  progress: SyncProgress
}

export interface DeviceSyncResultFrame {
  kind: 'device_sync_result'
  request_id: string
  op: 'analyze' | 'apply'
  ok: boolean
  plan: PlanSummary | null
  report: SyncReport | null
  error: string | null
}

const PHASES: SyncPhase[] = ['connecting', 'auth', 'downloading', 'analyzing', 'applying', 'done']
const str = (v: unknown): string => (typeof v === 'string' ? v : '')
const num = (v: unknown): number => (typeof v === 'number' && Number.isFinite(v) ? v : 0)

function asLastSync(v: unknown): LastSync | null {
  if (!v || typeof v !== 'object') return null
  const r = v as Record<string, unknown>
  if (typeof r.at !== 'string') return null
  return {
    at: r.at,
    sourceDeviceId: str(r.sourceDeviceId),
    sourceAlias: str(r.sourceAlias),
    categories: num(r.categories),
    created: num(r.created),
    updated: num(r.updated),
    deleted: num(r.deleted),
  }
}

function asDevice(v: unknown): RemoteSyncDevice | null {
  if (!v || typeof v !== 'object') return null
  const r = v as Record<string, unknown>
  if (typeof r.device_id !== 'string' || !r.device_id) return null
  return { deviceId: r.device_id, alias: str(r.alias), appVersion: str(r.app_version), hasSavedKey: r.has_saved_key === true }
}

function asPlan(v: unknown): PlanSummary | null {
  if (!v || typeof v !== 'object') return null
  const r = v as Record<string, unknown>
  if (typeof r.planId !== 'string' || !Array.isArray(r.conflicts) || !Array.isArray(r.categories)) return null
  return {
    ...(r as unknown as PlanSummary),
    notSent: Array.isArray(r.notSent) ? (r.notSent as unknown[]).filter((x): x is string => typeof x === 'string') : [],
    projects: Array.isArray(r.projects) ? (r.projects as PlanSummary['projects']) : [],
  }
}

function asReport(v: unknown): SyncReport | null {
  if (!v || typeof v !== 'object') return null
  const r = v as Record<string, unknown>
  return {
    counts: r.counts && typeof r.counts === 'object' ? (r.counts as SyncReport['counts']) : {},
    warnings: Array.isArray(r.warnings) ? (r.warnings as SyncReport['warnings']) : [],
    historyId: typeof r.historyId === 'string' ? r.historyId : null,
  }
}

/** Narrow a `device_sync_*` frame from the Host; `null` when it is not one or malformed. */
export function parseDeviceSyncFrame(
  o: Record<string, unknown>,
): DeviceSyncDevicesFrame | DeviceSyncProgressFrame | DeviceSyncResultFrame | null {
  switch (o.kind) {
    case 'device_sync_devices':
      return {
        kind: 'device_sync_devices',
        ok: o.ok === true,
        devices: Array.isArray(o.devices) ? o.devices.flatMap(d => asDevice(d) ?? []) : [],
        last: asLastSync(o.last),
        error: typeof o.error === 'string' ? o.error : o.ok === true ? null : 'sync_failed',
      }
    case 'device_sync_progress': {
      if (typeof o.request_id !== 'string') return null
      const phase = PHASES.includes(o.phase as SyncPhase) ? (o.phase as SyncPhase) : 'connecting'
      return { kind: 'device_sync_progress', request_id: o.request_id, progress: { phase, received: num(o.received), total: num(o.total) } }
    }
    case 'device_sync_result': {
      if (typeof o.request_id !== 'string' || (o.op !== 'analyze' && o.op !== 'apply')) return null
      const plan = o.op === 'analyze' ? asPlan(o.plan) : null
      const report = o.op === 'apply' ? asReport(o.report) : null
      const ok = o.ok === true && (o.op === 'analyze' ? !!plan : !!report)
      return {
        kind: 'device_sync_result',
        request_id: o.request_id,
        op: o.op,
        ok,
        plan,
        report,
        error: ok ? null : typeof o.error === 'string' ? o.error : 'sync_failed',
      }
    }
    default:
      return null
  }
}
