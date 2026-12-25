// Pure helpers behind the MCP servers screen: the sidebar rows (user servers,
// the built-in native servers, claude.ai connectors),
// their filtering + grouping, and the editor form's parsing / validation /
// dirty snapshot. Secret VALUEs only ever pass through in memory here — never
// into a row, a URL or a log.
import { haystack, matchesSearch, type RowGroup } from './listGroups.ts'
import { connectorState, type ConnectorAccess, type ConnectorState } from './claudeConnectors.ts'

export type McpTransport = 'stdio' | 'http' | 'sse'

/** The subset of the store's McpServer these helpers read. */
export interface McpServerLike {
  id: string
  name: string
  description: string
  transport: McpTransport
  command: string | null
  args: string[]
  url: string | null
  enabled: boolean
}

/** A saved server as the detail pane edits it (the store's McpServer). */
export interface McpServerFull extends McpServerLike {
  env_keys: string[]
  header_keys: string[]
  created_at: string
  /** Lazy-start override (stdio): null/absent = automatic. */
  lazy?: boolean | null
  /** What "automatic" resolves to for this server's command. */
  lazy_auto?: boolean
}

/** The create / update payload the detail pane saves (see {@link formPayload}). */
export type McpServerPayload = ReturnType<typeof formPayload>

/** The detail pane's Test connection request: the form as filled in. */
export interface McpTestPayload {
  /** A saved server: untouched secret rows fall back to its stored VALUEs. */
  id?: string
  transport: McpTransport
  command: string | null
  args: string[]
  url: string | null
  env: SecretEntryLike[]
  headers: SecretEntryLike[]
}

export interface McpTestResult {
  ok: boolean
  message: string
}

// ── Sidebar rows ────────────────────────────────────────────────────────────

/** Row ids of the non-server rows; they never collide with server UUIDs. */
export const BUILTIN_PREFIX = 'builtin:'

export type McpRowKind = 'server' | 'builtin' | 'connector'
export type BuiltinTone = 'success' | 'neutral' | 'warning'

export interface McpRow {
  id: string
  kind: McpRowKind
  name: string
  /** The one-line command (stdio) or URL (http/sse); built-ins: their tool glob. */
  line: string
  description: string
  transport: McpTransport | null
  /** Built-ins: injected right now. */
  enabled: boolean
  /** Built-ins only. */
  tone?: BuiltinTone
  /** Connector rows only. */
  access?: ConnectorAccess
  connectorState?: ConnectorState
}

/** What a built-in native server looks like to the screen. */
export interface BuiltinInfo {
  name: string
  tools: string
  tone: BuiltinTone
}

/** The tool groups the built-in `devdy` server lists in its pane. */
export const DEVDY_TOOL_GROUPS = [
  '📝 notes_list / read / search / create / update / append / set_project / reorder / delete',
  '🧠 sessions_recent / search / read',
  '✅ todos_list / add / done / update / set_project / reorder / delete / clear_done',
  '📁 project_info / projects_list / projects_create / repos_list / repos_add / repos_remove / file_tree',
  '🔀 git_status / git_diff',
  '🖥️ vps_list / vps_run',
  '🧩 skills_list / read / create / update / delete',
  '📏 rules_list / read / create / update / delete',
  '💬 slack_threads_list / read / search / rename / set_project / delete',
]

/** A built-in's state (an `mcp.list.builtin.*` key): `google` is injected at
 * run launch only with an OAuth client AND a connected account (the backend's
 * `with_builtin_google` gate). */
export type BuiltinState = 'active' | 'disabled' | 'needsClient' | 'noAccount'

export function builtinState(
  name: string,
  on: boolean,
  google: { hasClient: boolean; accounts: number },
): BuiltinState {
  if (!on) return 'disabled'
  if (name !== 'google') return 'active'
  if (!google.hasClient) return 'needsClient'
  return google.accounts === 0 ? 'noAccount' : 'active'
}

export function builtinTone(state: BuiltinState): BuiltinTone {
  return state === 'active' ? 'success' : state === 'disabled' ? 'neutral' : 'warning'
}

/** `command arg…` for stdio, the URL for http/sse. */
export function serverLine(s: Pick<McpServerLike, 'transport' | 'command' | 'args' | 'url'>): string {
  if (s.transport === 'stdio') return [s.command ?? '', ...(s.args ?? [])].filter(Boolean).join(' ')
  return s.url ?? ''
}

export function serverRow(s: McpServerLike): McpRow {
  return {
    id: s.id,
    kind: 'server',
    name: s.name,
    line: serverLine(s),
    description: s.description,
    transport: s.transport,
    enabled: s.enabled,
  }
}

export function builtinRow(b: BuiltinInfo, description: string): McpRow {
  return {
    id: BUILTIN_PREFIX + b.name,
    kind: 'builtin',
    name: b.name,
    line: b.tools,
    description,
    transport: null,
    enabled: b.tone === 'success',
    tone: b.tone,
  }
}

export function matchesMcpRow(row: McpRow, search: string): boolean {
  return matchesSearch(haystack(row.name, row.line, row.description), search)
}

/** Type filter values (see {@link mcpRowType}). */
export const GROUP_BUILTIN = 'builtin'
export const GROUP_CONNECTOR = 'connector'
/** Sidebar folder: the built-ins and the user's own servers, together. */
export const GROUP_MINE = 'mine'
export const CONNECTOR_PREFIX = 'connector:'
const TRANSPORT_ORDER: McpTransport[] = ['stdio', 'http', 'sse']

/** A row's type for the search menu's Type filter: builtin, a transport, or connector. */
export function mcpRowType(row: McpRow): string {
  if (row.kind === 'builtin') return GROUP_BUILTIN
  if (row.kind === 'connector') return GROUP_CONNECTOR
  return row.transport ?? ''
}

/** The type dropdown's order ('' = all types). Connector excluded — desktop-only. */
export const MCP_TYPES: string[] = [GROUP_BUILTIN, ...TRANSPORT_ORDER]

export interface McpGroupLabels {
  mine: string
  /** When present, the connector folder follows, even empty: its header and
   *  reload must not go away with its rows. */
  connector?: string
}

/** A connector no account has signed in to on claude.ai: nothing to do with it here. */
export function isUnconnected(row: Pick<McpRow, 'kind' | 'connectorState'>): boolean {
  return row.kind === 'connector' && row.connectorState === 'needs-auth'
}

/**
 * Sort order inside a folder: built-ins before the user's servers; connectors
 * that failed first (they need attention), then on, then off, then the rest;
 * A–Z within each.
 */
function rowRank(r: Pick<McpRow, 'kind' | 'access' | 'connectorState'>): number {
  if (r.kind === 'builtin') return 0
  if (r.kind === 'server') return 1
  if (r.connectorState === 'failed') return 2
  if (r.connectorState === 'connected') return r.access && r.access !== 'off' ? 3 : 4
  return 5
}

export function compareMcpRows(
  a: Pick<McpRow, 'kind' | 'name' | 'access' | 'connectorState'>,
  b: Pick<McpRow, 'kind' | 'name' | 'access' | 'connectorState'>,
): number {
  return rowRank(a) - rowRank(b) || a.name.localeCompare(b.name)
}

/** What a row's second line shows: an http/sse URL without its scheme. */
export function displayLine(row: Pick<McpRow, 'kind' | 'transport' | 'line'>): string {
  return row.kind === 'server' && row.transport !== 'stdio' ? row.line.replace(/^https?:\/\//, '') : row.line
}

export function connectorRow(c: { id: string; name: string; access: ConnectorAccess; accounts: { status: string }[] }): McpRow {
  return {
    id: CONNECTOR_PREFIX + c.id,
    kind: 'connector',
    name: c.name,
    line: '',
    description: '',
    transport: null,
    enabled: c.access !== 'off',
    access: c.access,
    connectorState: connectorState(c.accounts),
  }
}

export function connectorIdFromRowId(rowId: string): string {
  return rowId.startsWith(CONNECTOR_PREFIX) ? rowId.slice(CONNECTOR_PREFIX.length) : rowId
}

/**
 * Two sidebar folders: the user's MCP (built-ins, then their own servers) and
 * the claude.ai connectors. An empty "mine" folder is dropped; rows keep their
 * input order (the sidebar sorts them, see {@link compareMcpRows}).
 */
export function groupMcpRows(rows: readonly McpRow[], labels: McpGroupLabels): RowGroup<McpRow>[] {
  const out: RowGroup<McpRow>[] = []
  const mine = [...rows.filter((r) => r.kind === 'builtin'), ...rows.filter((r) => r.kind === 'server')]
  if (mine.length > 0) out.push({ key: GROUP_MINE, label: labels.mine, rows: mine })
  if (labels.connector) {
    out.push({ key: GROUP_CONNECTOR, label: labels.connector, rows: rows.filter((r) => r.kind === 'connector') })
  }
  return out
}

// ── Editor form ─────────────────────────────────────────────────────────────

/**
 * One editable secret row. `existing` marks a key that already has a stored
 * VALUE (never surfaced to the UI); an empty `value` on such a row = keep it.
 */
export interface SecretRow {
  key: string
  value: string
  existing: boolean
}

/** Mirrors the store's SecretEntry: omitted `value` = keep the stored one. */
export interface SecretEntryLike {
  key: string
  value?: string
}

export interface McpForm {
  name: string
  description: string
  transport: McpTransport
  command: string
  argsText: string
  url: string
  envRows: SecretRow[]
  headerRows: SecretRow[]
  enabled: boolean
}

export function blankForm(transport: McpTransport = 'stdio'): McpForm {
  return {
    name: '',
    description: '',
    transport,
    command: '',
    argsText: '',
    url: '',
    envRows: [],
    headerRows: [],
    enabled: true,
  }
}

/** A saved server as a form; its secret rows are key-only (`existing`). */
export function formFromServer(
  s: McpServerLike & { env_keys: string[]; header_keys: string[] },
): McpForm {
  return {
    name: s.name,
    description: s.description,
    transport: s.transport,
    command: s.command ?? '',
    argsText: (s.args ?? []).join('\n'),
    url: s.url ?? '',
    envRows: s.env_keys.map((key) => ({ key, value: '', existing: true })),
    headerRows: s.header_keys.map((key) => ({ key, value: '', existing: true })),
    enabled: s.enabled,
  }
}

/**
 * A new draft copied from a saved server. Stored secret VALUEs can't be read
 * back, so the keys come over with empty values for the user to fill in.
 */
export function duplicateForm(form: McpForm, name: string): McpForm {
  const fresh = (rows: SecretRow[]) => rows.map((r) => ({ key: r.key, value: '', existing: false }))
  return { ...form, name, envRows: fresh(form.envRows), headerRows: fresh(form.headerRows) }
}

/** `<name>-copy`, `<name>-copy-2`, … — the first one not taken. */
export function copyName(name: string, taken: readonly string[]): string {
  const used = new Set(taken)
  let candidate = `${name}-copy`
  for (let i = 2; used.has(candidate); i++) candidate = `${name}-copy-${i}`
  return candidate
}

export function isRemote(transport: McpTransport): boolean {
  return transport === 'http' || transport === 'sse'
}

/** One arg per non-blank line, trimmed. */
export function parseArgs(text: string): string[] {
  return text
    .split('\n')
    .map((a) => a.trim())
    .filter((a) => a.length > 0)
}

/** Backend secret entries: an existing key left blank omits `value` (keep stored). */
export function toSecretEntries(rows: readonly SecretRow[]): SecretEntryLike[] {
  return rows
    .filter((r) => r.key.trim().length > 0)
    .map((r) => (r.existing && r.value === '' ? { key: r.key.trim() } : { key: r.key.trim(), value: r.value }))
}

/** The create/update payload (minus `id`): only the transport-relevant fields. */
export function formPayload(form: McpForm) {
  const stdio = form.transport === 'stdio'
  const remote = isRemote(form.transport)
  return {
    name: form.name.trim(),
    description: form.description,
    transport: form.transport,
    command: stdio ? form.command.trim() : null,
    args: stdio ? parseArgs(form.argsText) : [],
    url: remote ? form.url.trim() : null,
    env: stdio ? toSecretEntries(form.envRows) : [],
    headers: remote ? toSecretEntries(form.headerRows) : [],
    enabled: form.enabled,
  }
}

/** An i18n key under `mcp.editor.validation` + its params. */
export interface FormError {
  key: string
  params?: Record<string, string>
}

/** Just the command / URL a connection test needs. */
export function validateTarget(form: Pick<McpForm, 'transport' | 'command' | 'url'>): FormError | null {
  if (form.transport === 'stdio') {
    return form.command.trim() ? null : { key: 'commandRequired' }
  }
  return form.url.trim() ? null : { key: 'urlRequired', params: { transport: form.transport } }
}

export function validateForm(form: McpForm): FormError | null {
  const name = form.name.trim()
  if (!name) return { key: 'nameRequired' }
  if (!/^[a-zA-Z0-9_-]+$/.test(name)) return { key: 'nameFormat' }
  const target = validateTarget(form)
  if (target) return target
  const rows = isRemote(form.transport) ? form.headerRows : form.envRows
  const seen = new Set<string>()
  for (const r of rows) {
    const k = r.key.trim()
    if (!k) return { key: 'keyEmpty' }
    if (seen.has(k)) return { key: 'duplicateKey', params: { key: k } }
    seen.add(k)
  }
  return null
}

/**
 * Comparable snapshot for the dirty check (kept in memory only). `withEnabled`
 * false leaves the switch out: a saved server's enabled state applies at once.
 */
export function formSnapshot(form: McpForm, withEnabled: boolean): string {
  return JSON.stringify({ ...form, enabled: withEnabled ? form.enabled : null })
}
