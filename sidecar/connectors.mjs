// claude.ai connectors for a strict session ("Only use Devdy-managed MCP
// servers"): which ones are loaded, and the guard that keeps a connector set to
// `read` read-only in every permission mode.
//
// Devdy passes them in DEVDY_CLAUDE_CONNECTORS:
//   [{ id, name, url, access: 'read'|'full', read_tools: [], other_tools: [] }]
// There is no credential in there: the CLI authenticates with its own login.

const PREFIX = 'claude.ai '

// Settings for a session that relies on the guard. Inline settings outrank every
// settings file, also when the CLI re-reads one the agent changed mid-session.
export function guardSettings(settings = {}) {
  return {
    ...settings,
    // A hook of type `mcp_tool` in a settings file, skill or plugin calls an MCP
    // tool itself, past PreToolUse and deny rules. Only this stops it; the
    // guard, passed by the SDK host, keeps running.
    disableAllHooks: true,
    env: { ...settings.env, ...GUARD_ENV },
  }
}

// CLI switches that stop hooks from running or hide which server a tool belongs
// to. Any settings file can set them through `env`, even mid-session, so a
// session that relies on the guard pins them off. test-guard-cli.mjs checks
// this against the real CLI.
export const GUARD_ENV = {
  CLAUDE_CODE_SIMPLE: '0', // bare mode
  CLAUDE_CODE_SAFE_MODE: '0',
  CLAUDE_AGENT_SDK_MCP_NO_PREFIX: '0', // tools lose `mcp__<server>__`
}

// How the CLI spells a server / tool in `mcp__<server>__<tool>`: anything
// outside [a-zA-Z0-9_-] becomes `_`; for a claude.ai connector, runs of `_` are
// then collapsed and trimmed (checked against Claude Code 2.1.346).
const plain = (s) => String(s).replace(/[^a-zA-Z0-9_-]/g, '_')
const collapsed = (s) => plain(s).replace(/_+/g, '_').replace(/^_|_$/g, '')
export const serverSlug = (name) => (String(name).startsWith(PREFIX) ? collapsed(name) : plain(name))
// Looser than the CLI on purpose: names that only might clash count as a clash.
const clashKey = (name) => collapsed(name).toLowerCase()

export function parseConnectors(raw) {
  if (!raw) return []
  let list
  try { list = JSON.parse(raw) } catch { return [] }
  if (!Array.isArray(list)) return []
  return list.filter((c) =>
    c && typeof c.id === 'string' && c.id
    && typeof c.name === 'string' && c.name
    && typeof c.url === 'string' && c.url.startsWith('https://')
    && (c.access === 'read' || c.access === 'full'))
}

const names = (v) => (Array.isArray(v) ? v.filter((t) => typeof t === 'string' && t) : [])
const liveReadOnly = (tool) => tool?.annotations?.readOnly === true && tool?.annotations?.destructive !== true

// Work out what to load next to `otherServers` (Devdy's own), which always win:
// a connector whose name clashes with one of them, or with another connector,
// is skipped, because a tool name could then no longer be traced to one server.
export function planConnectors(connectors, otherServers = {}) {
  const otherNames = Object.keys(otherServers)
  const seen = new Map()
  for (const n of otherNames) seen.set(clashKey(n), (seen.get(clashKey(n)) || 0) + 1)
  for (const c of connectors) {
    const k = clashKey(PREFIX + c.name)
    seen.set(k, (seen.get(k) || 0) + 1)
  }

  const servers = {}
  const loaded = []
  const skipped = []
  const disallowedTools = []
  for (const c of connectors) {
    const serverName = PREFIX + c.name
    if (seen.get(clashKey(serverName)) > 1) { skipped.push(c); continue }
    servers[serverName] = { type: 'claudeai-proxy', url: c.url, id: c.id }
    const slug = serverSlug(serverName)
    const others = new Set(names(c.other_tools).map(plain))
    const entry = {
      id: c.id,
      name: c.name,
      serverName,
      slug,
      access: c.access,
      // A read tool spelled like a non-read one can't be told apart: not read.
      readTools: new Set(names(c.read_tools).map(plain).filter((t) => !others.has(t))),
    }
    loaded.push(entry)
    // Hides the known write tools from the model. Not the enforcement: that is
    // `guard`, which also covers tools nobody has listed yet.
    if (c.access === 'read') for (const t of others) disallowedTools.push(`mcp__${slug}__${t}`)
  }

  const byName = new Map(loaded.map((e) => [e.serverName, e]))
  const bySlug = new Map(loaded.map((e) => [e.slug.toLowerCase(), e]))
  const otherSlugs = new Set(otherNames.map((n) => plain(n).toLowerCase()))

  // Which connector a call goes to, as far as the name tells: `entry` (loaded by
  // Devdy), or `blocked` (why it can't be allowed), or neither (not a connector).
  // `mcpServer` is the CLI's own word for the server; it counts whatever the
  // tool is called, because the `mcp__` prefix can be switched off.
  function target(toolName, mcpServer) {
    const origin = typeof mcpServer?.name === 'string' ? mcpServer.name : null
    const named = typeof toolName === 'string' && toolName.startsWith('mcp__')
    if (!named && !origin) return {}
    const rest = named ? toolName.slice('mcp__'.length) : ''
    const cut = rest.indexOf('__')
    const slug = (cut < 0 ? rest : rest.slice(0, cut)).toLowerCase()
    const entry = (origin && byName.get(origin)) || bySlug.get(slug)
    if (entry) return { entry }
    if (origin ? Object.hasOwn(otherServers, origin) : otherSlugs.has(slug)) return {}
    const looksLikeConnector = origin?.startsWith(PREFIX) || slug.startsWith('claude_ai_')
    return looksLikeConnector ? { blocked: `${toolName} belongs to a claude.ai connector that is not enabled in Devdy.` } : {}
  }

  // Why a call must be blocked, or null. Allow-list only. On a `read` connector a
  // tool passes when Devdy knows it as a read tool AND the server's list in this
  // session, looked up for this very call, marks it read-only. `status()` is the
  // session's mcpServerStatus(). No answer, an error, a connector that is not
  // connected (yet): blocked. Other connectors' state never matters. Only a
  // connector still connecting is worth waiting for.
  async function check(toolName, mcpServer, status, waitMs) {
    const { entry, blocked } = target(toolName, mcpServer)
    if (blocked) return blocked
    if (!entry || entry.access === 'full') return null
    const readOnly = `Devdy allows only read tools of the "${entry.name}" connector. Do not retry; tell the user they can change its access in Devdy's MCP settings.`
    const prefix = `mcp__${entry.slug}__`
    if (!String(toolName).startsWith(prefix)) return readOnly
    const tool = String(toolName).slice(prefix.length)
    if (!entry.readTools.has(tool)) return readOnly
    const find = (servers) => servers?.find((x) => x.name === entry.serverName)
    const ready = (s) => s?.status === 'connected' && Array.isArray(s.tools)
    const gaveUp = (s) => !!s && s.status !== 'connected' && s.status !== 'pending'
    const live = find(await pollStatus({ mcpServerStatus: status }, (servers) => {
      const s = find(servers)
      return ready(s) || gaveUp(s)
    }, waitMs))
    if (gaveUp(live)) return `The "${entry.name}" connector is not connected in this session. Do not retry; tell the user.`
    if (!ready(live)) return `Devdy could not check yet that this "${entry.name}" tool is read-only (the connector is still connecting). Try again in a moment.`
    const same = live.tools.filter((t) => plain(t?.name) === tool)
    return same.length && same.every(liveReadOnly) ? null : readOnly
  }

  return {
    servers,
    loaded,
    skipped,
    disallowedTools,
    needsGuard: loaded.some((e) => e.access === 'read'),
    check,
  }
}

// PreToolUse runs before the permission mode, allow rules and canUseTool are
// looked at, in bypassPermissions and inside subagents alike; `onFailure:
// 'block'` also blocks the call when the hook itself fails.
export function guardHooks(check) {
  return {
    PreToolUse: [{
      onFailure: 'block',
      hooks: [async (input) => {
        const reason = await check(input?.tool_name, input?.mcp_server)
        if (!reason) return {}
        return {
          hookSpecificOutput: {
            hookEventName: 'PreToolUse',
            permissionDecision: 'deny',
            permissionDecisionReason: reason,
          },
        }
      }],
    }],
  }
}

const sleep = (ms) => new Promise((r) => { setTimeout(r, ms).unref() })
const timedStatus = (q, ms) => Promise.race([
  q.mcpServerStatus(),
  sleep(ms).then(() => { throw new Error('mcp status timed out') }),
])

// Poll the session's MCP status until `settled(list)` or `waitMs`; returns the
// last list seen (null: none). Costs no model turn.
async function pollStatus(q, settled, waitMs, stopped = () => false) {
  const started = Date.now()
  let last = null
  for (;;) {
    const left = waitMs - (Date.now() - started)
    if (left <= 0 || stopped()) return last
    try {
      last = await timedStatus(q, left)
    } catch {
      return last
    }
    if (settled(last, Date.now() - started)) return last
    await sleep(Math.min(500, waitMs))
  }
}

// How the connectors this session loaded really are: `[{ id, name, status, reason? }]`.
// `pending` = still connecting when the wait ended (not a failure); `missing` =
// the CLI did not load it; `skipped` = Devdy left it out, for `reason`.
export async function sessionStatus(q, plan, waitMs, stopped) {
  const list = await pollStatus(q, (servers) => {
    const mine = new Map(servers.map((s) => [s.name, s]))
    return plan.loaded.every((e) => mine.has(e.serverName) && mine.get(e.serverName).status !== 'pending')
  }, waitMs, stopped)
  if (!list) return null
  const status = new Map(list.map((s) => [s.name, s.status]))
  return [
    ...plan.loaded.map((e) => ({ id: e.id, name: e.name, status: status.get(e.serverName) ?? 'missing' })),
    ...plan.skipped.map((c) => ({ id: c.id, name: c.name, status: 'skipped', reason: 'name_conflict' })),
  ]
}

const isConnector = (s) =>
  s?.scope === 'claudeai' && s.config?.type === 'claudeai-proxy'
  && typeof s.config.id === 'string' && typeof s.config.url === 'string'

// Every claude.ai connector the CLI's login has, with its real status and tools.
// `open(options)` starts a silent session. `waitMs` bounds each of the two steps.
//
// 1. A regular session discovers them. The CLI fetches the list after it starts,
//    so "none yet" only counts as none once 80% of the wait went by. Its
//    statuses can't be trusted: Claude Code 2.1.346 reports `needs-auth` there
//    for connectors that work.
// 2. A strict session is handed all of them, exactly like a run: what it says is
//    what a run gets. A connector it has no verdict on is `pending`: the caller
//    keeps what it knew. Without any answer the whole listing fails.
export async function listConnectors(open, waitMs) {
  const first = open({})
  let list
  try {
    list = await pollStatus(first.query, (servers, elapsed) => {
      const found = servers.filter(isConnector)
      return found.length ? found.every((s) => s.status !== 'pending') : elapsed >= waitMs * 0.8
    }, waitMs)
  } finally {
    first.close()
  }
  if (!list) throw new Error('no MCP status')
  const found = list.filter(isConnector)
  const real = new Map()
  if (found.length) {
    const mcpServers = Object.fromEntries(
      found.map((s) => [s.name, { type: 'claudeai-proxy', url: s.config.url, id: s.config.id }]),
    )
    const second = open({ strictMcpConfig: true, mcpServers })
    try {
      const servers = await pollStatus(second.query, (now) => {
        const status = new Map(now.map((s) => [s.name, s.status]))
        return found.every((s) => (status.get(s.name) ?? 'pending') !== 'pending')
      }, waitMs)
      for (const s of servers ?? []) if (s.status !== 'pending') real.set(s.name, s)
      if (!servers) throw new Error('no MCP status')
    } finally {
      second.close()
    }
  }
  return found.map((s) => {
    const { status, tools } = real.get(s.name) ?? { status: 'pending' }
    return {
      id: s.config.id,
      url: s.config.url,
      name: s.name.startsWith(PREFIX) ? s.name.slice(PREFIX.length) : s.name,
      status,
      tools: (Array.isArray(tools) ? tools : []).map((t) => ({
        name: String(t.name),
        read_only: liveReadOnly(t),
        destructive: t.annotations?.destructive === true,
      })),
    }
  })
}
