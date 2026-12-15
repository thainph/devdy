// Pure types and helpers for claude.ai connectors — no Vue/Tauri imports.
// Contract: .workspace/docs/03-design/claude-connectors.md

export type ConnectorAccess = 'off' | 'read' | 'full'
export const CONNECTOR_ACCESSES: ConnectorAccess[] = ['off', 'read', 'full']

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

/** Tools in the read tier: only those with read_only === true. */
export function readTools(tools: ConnectorTool[]): ConnectorTool[] {
  return tools.filter((t) => t.read_only)
}

/**
 * Tools blocked in read tier: not read_only (write, delete, and unlabeled).
 * Per contract: unlabeled = fail-closed, treated as write.
 */
export function writeTools(tools: ConnectorTool[]): ConnectorTool[] {
  return tools.filter((t) => !t.read_only)
}

/**
 * Returns the uniform access level across all connected connectors, or null
 * when mixed or when no connector has a connected account.
 */
export function setAllCurrentAccess(connectors: ClaudeConnector[]): ConnectorAccess | null {
  const connected = connectors.filter((c) => hasConnectedAccount(c.accounts))
  if (connected.length === 0) return null
  const accesses = new Set(connected.map((c) => c.access))
  return accesses.size === 1 ? ([...accesses][0] as ConnectorAccess) : null
}
