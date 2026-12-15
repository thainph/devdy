// Pure types and helpers for claude.ai connectors — no Vue/Tauri imports.
// Contract: .workspace/docs/03-design/claude-connectors.md

export type ConnectorAccess = 'off' | 'read' | 'full'
export const CONNECTOR_ACCESSES: ConnectorAccess[] = ['off', 'read', 'full']

/** Where an account's connectors are signed in. */
export const CLAUDE_CONNECTORS_URL = 'https://claude.ai/settings/connectors'

export interface ConnectorTool {
  name: string
  read_only: boolean
  destructive: boolean
}

export interface ConnectorAccountStatus {
  account_id: string
  label: string
  status: 'connected' | 'needs-auth' | 'failed' | 'unknown'
}

export interface ClaudeConnector {
  id: string
  name: string
  access: ConnectorAccess
  tools: ConnectorTool[]
  accounts: ConnectorAccountStatus[]
}

export interface ClaudeConnectorList {
  connectors: ClaudeConnector[]
  refreshed_at: string | null
  strict: boolean
}

export interface ProjectConnector {
  id: string
  name: string
  default_access: ConnectorAccess
  override: ConnectorAccess | null
  accounts: ConnectorAccountStatus[]
  tools: ConnectorTool[]
}

/** True when at least one account has status 'connected'. */
export function hasConnectedAccount(accounts: ConnectorAccountStatus[]): boolean {
  return accounts.some((a) => a.status === 'connected')
}

/** Effective access for a project connector: override takes precedence over default. */
export function resolveProjectAccess(c: ProjectConnector): ConnectorAccess {
  return c.override ?? c.default_access
}

/** Tools the read tier lets through (the backend's own rule, see `run_connectors`). */
export function readTools(tools: ConnectorTool[]): ConnectorTool[] {
  return tools.filter((t) => t.read_only && !t.destructive)
}

/**
 * Tools blocked in the read tier: write, delete, and unlabeled.
 * Per contract: unlabeled = fail-closed, treated as write.
 */
export function writeTools(tools: ConnectorTool[]): ConnectorTool[] {
  return tools.filter((t) => !t.read_only || t.destructive)
}

/**
 * What "Set all" currently reads: the level every connected connector is at, or
 * null when they differ. "Off" also needs the disconnected ones to be off: they
 * come back with their level once an account connects.
 */
export function setAllCurrentAccess(connectors: ClaudeConnector[]): ConnectorAccess | null {
  const connected = connectors.filter((c) => hasConnectedAccount(c.accounts))
  const levels = new Set((connected.length ? connected : connectors).map((c) => c.access))
  if (levels.size !== 1) return null
  const [level] = levels
  return level === 'off' && connectors.some((c) => c.access !== 'off') ? null : level
}

// ── Levels ──────────────────────────────────────────────────────────────────

const RANK: Record<ConnectorAccess, number> = { off: 0, read: 1, full: 2 }

/** The backend refuses to raise a level while no account is connected; lowering always works. */
export function canSetAccess(
  accounts: ConnectorAccountStatus[],
  current: ConnectorAccess,
  next: ConnectorAccess,
): boolean {
  return RANK[next] <= RANK[current] || hasConnectedAccount(accounts)
}

export function withAccess(list: ClaudeConnectorList, id: string, access: ConnectorAccess): ClaudeConnectorList {
  return { ...list, connectors: list.connectors.map((c) => (c.id === id ? { ...c, access } : c)) }
}

/** "Set all": `off` reaches every connector, other levels only connected ones. */
export function withAllAccess(list: ClaudeConnectorList, access: ConnectorAccess): ClaudeConnectorList {
  return {
    ...list,
    connectors: list.connectors.map((c) =>
      access === 'off' || hasConnectedAccount(c.accounts) ? { ...c, access } : c,
    ),
  }
}

export function withOverride(
  list: ProjectConnector[],
  id: string,
  override: ConnectorAccess | null,
): ProjectConnector[] {
  return list.map((c) => (c.id === id ? { ...c, override } : c))
}

/** A project lists the connectors that are on by default or that it chose itself; the rest can be added. */
export function splitProjectConnectors(list: ProjectConnector[]): {
  shown: ProjectConnector[]
  addable: ProjectConnector[]
} {
  const isShown = (c: ProjectConnector) => c.override !== null || c.default_access !== 'off'
  return {
    shown: list.filter(isShown),
    addable: list.filter((c) => !isShown(c) && hasConnectedAccount(c.accounts)),
  }
}

// ── Status & errors ─────────────────────────────────────────────────────────

export type ConnectorState = 'connected' | 'needs-auth' | 'failed' | 'unknown'

/** One word for all accounts. Not connected anywhere: a sign-in the user can do comes first. */
export function connectorState(accounts: { status: string }[]): ConnectorState {
  for (const s of ['connected', 'needs-auth', 'failed'] as const) {
    if (accounts.some((a) => a.status === s)) return s
  }
  return 'unknown'
}

const ERROR_CODES = [
  'connector_not_found',
  'connector_access_invalid',
  'connector_not_connected',
  'connector_refresh_failed',
] as const
/** `list_failed`: a list could not be read (the UI's own code). */
export type ConnectorErrorCode = (typeof ERROR_CODES)[number] | 'list_failed' | 'unknown'

/** The short code of a command error (an i18n key under `mcp.connector.errors`); never its raw text. */
export function connectorErrorCode(e: unknown): ConnectorErrorCode {
  const text = e instanceof Error ? e.message : String(e)
  return ERROR_CODES.find((c) => c === text) ?? 'unknown'
}

// ── Connectors a run can't use ──────────────────────────────────────────────

export type UnavailableReason = 'not_connected' | 'failed' | 'name_conflict' | 'guard_unavailable'

/** Payload of `claude_connectors_unavailable`; an empty list = the run is fine again. */
export interface ConnectorsUnavailable {
  run_id: string
  account_id: string
  account_label: string
  connectors: { id: string; name: string; reason: UnavailableReason }[]
}

export interface RunConnectorWarning {
  accountLabel: string
  connectors: ConnectorsUnavailable['connectors']
  /** The user hid it for this run. */
  hidden: boolean
}

/**
 * The warnings after an event. Hiding lasts for the run, until it names a
 * connector (or a reason) the user has not seen.
 */
export function withRunWarning(
  warnings: Record<string, RunConnectorWarning>,
  e: ConnectorsUnavailable,
): Record<string, RunConnectorWarning> {
  const { [e.run_id]: before, ...others } = warnings
  const keys = new Set(before?.connectors.map((c) => `${c.id} ${c.reason}`))
  // Recovered: only a hidden warning is remembered, so it does not come back.
  if (e.connectors.length === 0) {
    return before?.hidden ? { ...others, [e.run_id]: before } : others
  }
  const hidden = !!before?.hidden && e.connectors.every((c) => keys.has(`${c.id} ${c.reason}`))
  return { ...others, [e.run_id]: { accountLabel: e.account_label, connectors: e.connectors, hidden } }
}

/** The banner's parts: connectors with the same reason share one message. */
export function groupByReason(
  connectors: ConnectorsUnavailable['connectors'],
): { reason: UnavailableReason; names: string[] }[] {
  const groups = new Map<UnavailableReason, string[]>()
  for (const c of connectors) groups.set(c.reason, [...(groups.get(c.reason) ?? []), c.name])
  return [...groups].map(([reason, names]) => ({ reason, names }))
}
