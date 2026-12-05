// The MCP servers screen on the Remote Control wire (host feature `mcp_admin`,
// src-tauri/src/remote/mcp_admin.rs): the list (env / header key NAMES and
// whether a value is stored — never a value), the switches, add / edit /
// delete and Test connection.
//
// Secret values only travel web → Host, write-only, and only for what the
// form says changed. What the Host executes (an existing server's transport,
// command, args and URL; a new stdio server) is never sent: the Host refuses
// it (`desktop_only`), and the pane keeps it read-only.
//
// Pure logic only — no Vue / Tauri imports — so it is unit-tested directly
// (src/lib/__tests__/remoteMcp.test.mjs).
import type { CmdPayload } from '../../controller/protocol.ts'
import type { McpServerFull, McpServerPayload, McpTestPayload, McpTransport, SecretEntryLike } from '../mcpRows.ts'

export const FEATURE_MCP_ADMIN = 'mcp_admin'

export interface McpKeyWire {
  key: string
  has_value: boolean
}

export interface McpServerWire {
  id: string
  name: string
  description: string
  transport: McpTransport
  command: string | null
  args: string[]
  url: string | null
  /** Part of the URL or an argument is masked on the Host. */
  masked: boolean
  env: McpKeyWire[]
  headers: McpKeyWire[]
  enabled: boolean
  created_at: string
}

export interface McpBuiltinWire {
  name: string
  enabled: boolean
}

export interface McpServersKind {
  kind: 'mcp_servers'
  servers: McpServerWire[]
  builtins: McpBuiltinWire[]
  google_has_client: boolean
  google_accounts: number
  default_engine: string
}

export interface McpTestResultKind {
  kind: 'mcp_test_result'
  item_id: string
  ok: boolean
  /** Masked on the Host; null when it could not be masked safely. */
  message: string | null
}

type Obj = Record<string, unknown>

const isObj = (v: unknown): v is Obj => !!v && typeof v === 'object' && !Array.isArray(v)
const list = (v: unknown): Obj[] => (Array.isArray(v) ? v.filter(isObj) : [])
const strings = (v: unknown): string[] => (Array.isArray(v) ? v.filter((s): s is string => typeof s === 'string') : [])
const optStr = (v: unknown): string | null => (typeof v === 'string' && v !== '' ? v : null)
const TRANSPORTS: McpTransport[] = ['stdio', 'http', 'sse']

function keys(v: unknown): McpKeyWire[] {
  return list(v)
    .filter((k) => typeof k.key === 'string')
    .map((k) => ({ key: k.key as string, has_value: k.has_value === true }))
}

function server(o: Obj): McpServerWire | null {
  if (typeof o.id !== 'string' || typeof o.name !== 'string') return null
  if (!TRANSPORTS.includes(o.transport as McpTransport)) return null
  return {
    id: o.id,
    name: o.name,
    description: typeof o.description === 'string' ? o.description : '',
    transport: o.transport as McpTransport,
    command: optStr(o.command),
    args: strings(o.args),
    url: optStr(o.url),
    masked: o.masked === true,
    env: keys(o.env),
    headers: keys(o.headers),
    enabled: o.enabled === true,
    created_at: typeof o.created_at === 'string' ? o.created_at : '',
  }
}

/** Narrow an `mcp_servers` frame. */
export function parseMcpServers(o: Obj): McpServersKind | null {
  if (!Array.isArray(o.servers)) return null
  return {
    kind: 'mcp_servers',
    servers: list(o.servers).map(server).filter((s): s is McpServerWire => !!s),
    builtins: list(o.builtins)
      .filter((b) => typeof b.name === 'string')
      .map((b) => ({ name: b.name as string, enabled: b.enabled !== false })),
    google_has_client: o.google_has_client === true,
    google_accounts: typeof o.google_accounts === 'number' && o.google_accounts > 0 ? o.google_accounts : 0,
    default_engine: typeof o.default_engine === 'string' ? o.default_engine : 'claude',
  }
}

/** Narrow an `mcp_test_result` frame. */
export function parseMcpTestResult(o: Obj): McpTestResultKind | null {
  if (typeof o.item_id !== 'string' || typeof o.ok !== 'boolean') return null
  return { kind: 'mcp_test_result', item_id: o.item_id, ok: o.ok, message: optStr(o.message) }
}

/** A listed server in the shape the shared detail pane edits. */
export function serverFromWire(s: McpServerWire): McpServerFull {
  return {
    id: s.id,
    name: s.name,
    description: s.description,
    transport: s.transport,
    command: s.command,
    args: s.args,
    url: s.url,
    enabled: s.enabled,
    env_keys: s.env.map((k) => k.key),
    header_keys: s.headers.map((k) => k.key),
    created_at: s.created_at,
  }
}

/** Whether `key` of `s` has a stored value (the "stored" badge). */
export function keyHasValue(s: McpServerWire, key: string): boolean {
  return [...s.env, ...s.headers].some((k) => k.key === key && k.has_value)
}

/** What the web may do with a saved server, beyond editing its name, description and keys. */
export function webCanDuplicate(s: McpServerWire): boolean {
  // A copy is a new server: a stdio one (a process) is the desktop's to add,
  // and a masked URL can't be copied.
  return s.transport !== 'stdio' && !s.masked
}

/** Whether the web may add a catalog entry (a new stdio process is desktop-only). */
export function webCanAddTransport(transport: McpTransport): boolean {
  return transport !== 'stdio'
}

// ---- Commands -----------------------------------------------------------------------

/** One env / header row on the wire: no `value` = keep the stored one. */
export type McpEntryWire = SecretEntryLike

export interface McpCmdWire {
  name?: string
  description?: string
  transport?: McpTransport
  url?: string
  env?: McpEntryWire[]
  headers?: McpEntryWire[]
  enabled?: boolean
}

const cmd = (action: CmdPayload['action'], rest: Partial<CmdPayload> = {}): CmdPayload => ({ kind: 'cmd', action, ...rest })

const rows = (entries: readonly SecretEntryLike[]): McpEntryWire[] =>
  entries.map((e) => (e.value === undefined ? { key: e.key } : { key: e.key, value: e.value }))

export const mcpListCmd = (): CmdPayload => cmd('mcp_list')

/** A new http / sse server (a stdio one is refused: `desktop_only`). */
export function mcpServerCreateCmd(p: McpServerPayload, clientMsgId: string): CmdPayload {
  return cmd('mcp_server_create', {
    client_msg_id: clientMsgId,
    mcp: {
      name: p.name,
      description: p.description,
      transport: p.transport,
      url: p.url ?? '',
      headers: rows(p.headers),
      enabled: p.enabled,
    },
  })
}

/**
 * An edit of a saved server: its name, description and the key rows of its
 * transport. The target (transport, command, args, URL) is left out — it is
 * the desktop's to change.
 */
export function mcpServerUpdateCmd(server: Pick<McpServerFull, 'id' | 'transport'>, p: McpServerPayload): CmdPayload {
  const own = server.transport === 'stdio' ? { env: rows(p.env) } : { headers: rows(p.headers) }
  return cmd('mcp_server_update', { item_id: server.id, mcp: { name: p.name, description: p.description, ...own } })
}

export const mcpServerDeleteCmd = (id: string): CmdPayload => cmd('mcp_server_delete', { item_id: id })

export const mcpServerSetEnabledCmd = (id: string, enabled: boolean): CmdPayload =>
  cmd('mcp_server_set_enabled', { item_id: id, enabled })

export const mcpBuiltinSetEnabledCmd = (name: string, enabled: boolean): CmdPayload =>
  cmd('mcp_builtin_set_enabled', { item_id: name, enabled })

/**
 * Test a saved server on the Host with its stored target; values typed for
 * its stored keys (not saved yet) are tried on top. Other rows stay out: a
 * test never adds a variable.
 */
export function mcpServerTestCmd(server: McpServerFull, p: McpTestPayload): CmdPayload {
  const stdio = server.transport === 'stdio'
  const stored = new Set(stdio ? server.env_keys : server.header_keys)
  const typed = (stdio ? p.env : p.headers).filter((e) => e.value !== undefined && e.value !== '' && stored.has(e.key))
  const entries = typed.map((e) => ({ key: e.key, value: e.value as string }))
  return cmd('mcp_server_test', { item_id: server.id, mcp: stdio ? { env: entries } : { headers: entries } })
}
