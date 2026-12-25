// Pure helpers behind the Servers screen: sidebar filtering (search, tag,
// status) and grouping by first tag, the status summary chips, a row's
// `user@host` line, the tag-chip editor's parsing, the key storage label, the
// SSH command the row's Copy SSH copies, and the "Test all" summary.
import { groupRows, haystack, matchesSearch, splitTags, type RowGroup } from './listGroups.ts'

export type ServerStatus = 'online' | 'offline' | 'unknown'

/** The subset of the store's VpsServer these helpers read. */
export interface ServerLike {
  id: string
  label: string
  host: string
  port: number
  username: string
  tags: string | null
  status: 'online' | 'offline' | 'unknown' | null
}

export interface ServerFilters {
  search: string
  /** '' = every tag. */
  tag: string
  /** '' or omitted = every status. */
  status?: ServerStatus | ''
}

/** A never-tested server (null status) counts as unknown. */
export function serverStatus(server: Pick<ServerLike, 'status'>): ServerStatus {
  return server.status === 'online' || server.status === 'offline' ? server.status : 'unknown'
}

export function matchesServer(server: ServerLike, filters: ServerFilters): boolean {
  const tags = splitTags(server.tags)
  if (filters.tag && !tags.includes(filters.tag)) return false
  if (filters.status && serverStatus(server) !== filters.status) return false
  const hay = haystack(server.label, server.host, server.username, ...tags)
  return matchesSearch(hay, filters.search)
}

export function filterServers<T extends ServerLike>(servers: readonly T[], filters: ServerFilters): T[] {
  return servers.filter((s) => matchesServer(s, filters))
}

export type ServerStatusCounts = Record<ServerStatus, number>

/** How many servers are online / offline / never checked (the sidebar's summary chips). */
export function countStatuses(servers: readonly Pick<ServerLike, 'status'>[]): ServerStatusCounts {
  const counts: ServerStatusCounts = { online: 0, offline: 0, unknown: 0 }
  for (const s of servers) counts[serverStatus(s)]++
  return counts
}

/** A row's second line: `user@host`, with `:port` only off the default 22. */
export function serverTarget(server: Pick<ServerLike, 'host' | 'port' | 'username'>): string {
  const target = `${server.username}@${server.host}`
  return server.port === 22 ? target : `${target}:${server.port}`
}

/** Every tag in use, A–Z. */
export function allServerTags(servers: readonly ServerLike[]): string[] {
  const set = new Set<string>()
  for (const s of servers) for (const tag of splitTags(s.tags)) set.add(tag)
  return [...set].sort((a, b) => a.localeCompare(b))
}

/** Sidebar folders: by first tag, untagged last. */
export function groupServers<T extends ServerLike>(servers: readonly T[], untaggedLabel: string): RowGroup<T>[] {
  return groupRows(servers, (s) => splitTags(s.tags)[0] ?? null, (key) => key, untaggedLabel)
}

/** Adds the comma-separated tags typed in `input` to `tags` (trimmed, no duplicates). */
export function addTags(tags: readonly string[], input: string): string[] {
  const out = [...tags]
  for (const tag of splitTags(input)) if (!out.includes(tag)) out.push(tag)
  return out
}

/** Chips → the stored comma-separated string (none → null). */
export function joinTags(tags: readonly string[]): string | null {
  const clean = splitTags(tags.join(','))
  return clean.length > 0 ? clean.join(', ') : null
}

/** Characters a POSIX shell takes literally, so a word made of them needs no quotes. */
const SHELL_SAFE = /^[A-Za-z0-9_@%+=:,./-]+$/

/** `value` as one shell word: bare when safe, else single-quoted (`'` → `'\''`). */
export function shellQuote(value: string): string {
  if (SHELL_SAFE.test(value)) return value
  return `'${value.replace(/'/g, `'\\''`)}'`
}

/** A key path as a shell word; a stored leading `~/` stays outside the quotes so
 * the terminal still expands it (Devdy's own copies are absolute paths). */
function quotePath(path: string): string {
  return path.startsWith('~/') ? `~/${shellQuote(path.slice(2))}` : shellQuote(path)
}

/**
 * The terminal command for a saved server: `-p` only off the default 22, and
 * `-i <key>` only for a key that is the user's own file (`key_storage` 'file').
 * A Keychain key has no file to point at (load it into an agent first); agent
 * auth needs no `-i`; a passphrase never goes in.
 */
export function sshCommand(
  server: Pick<ServerLike, 'host' | 'port' | 'username'> & {
    auth_method?: 'agent' | 'key'
    private_key_path?: string | null
    key_storage?: 'keychain' | 'file' | null
  },
): string {
  const parts = ['ssh']
  const key = server.auth_method === 'key' && server.key_storage !== 'keychain' ? server.private_key_path?.trim() : ''
  if (key) parts.push('-i', quotePath(key))
  if (server.port !== 22) parts.push('-p', String(server.port))
  parts.push(shellQuote(`${server.username}@${server.host}`))
  return parts.join(' ')
}

/** What the detail pane says about a key-auth server's private key. */
export type KeyState = 'keychain' | 'keychainMissing' | 'file' | 'fileMissing' | 'none'

export interface KeyLike {
  auth_method: string
  key_storage?: 'keychain' | 'file' | null
  key_present?: boolean
}

export function keyState(server: KeyLike): KeyState {
  if (server.auth_method !== 'key') return 'none'
  if (server.key_storage === 'keychain') return server.key_present ? 'keychain' : 'keychainMissing'
  if (server.key_storage === 'file') return server.key_present ? 'file' : 'fileMissing'
  return 'none'
}

/** A key stored without a passphrase deserves a (soft) warning; unknown → no warning. */
export function keyNeedsPassphraseWarning(server: KeyLike & { key_encrypted?: boolean | null }): boolean {
  return keyState(server) === 'keychain' && server.key_encrypted === false
}

/** Counts the results of a "Test all" run (a rejected test counts as offline). */
export function summarizeTests(results: ReadonlyArray<PromiseSettledResult<{ ok: boolean }>>): {
  online: number
  offline: number
} {
  let online = 0
  for (const r of results) if (r.status === 'fulfilled' && r.value.ok) online++
  return { online, offline: results.length - online }
}
