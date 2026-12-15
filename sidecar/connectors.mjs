// claude.ai connectors for a strict session ("Only use Devdy-managed MCP
// servers"): which ones are loaded, and the guard that keeps a connector set to
// `read` read-only in every permission mode.
//
// Devdy passes them in DEVDY_CLAUDE_CONNECTORS:
//   [{ id, name, url, access: 'read'|'full', read_tools: [], other_tools: [] }]
// There is no credential in there: the CLI authenticates with its own login.

const PREFIX = 'claude.ai '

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

  // Why a call must be blocked, or null. Allow-list only: on a `read` connector
  // every tool outside `readTools` is blocked, and so is a claude.ai tool that
  // can't be traced to a loaded connector.
  function guard(toolName, mcpServer) {
    if (typeof toolName !== 'string' || !toolName.startsWith('mcp__')) return null
    const rest = toolName.slice('mcp__'.length)
    const cut = rest.indexOf('__')
    const slug = (cut < 0 ? rest : rest.slice(0, cut)).toLowerCase()
    const origin = typeof mcpServer?.name === 'string' ? mcpServer.name : null
    const entry = (origin && byName.get(origin)) || bySlug.get(slug)
    if (!entry) {
      if (origin ? Object.hasOwn(otherServers, origin) : otherSlugs.has(slug)) return null
      const looksLikeConnector = origin?.startsWith(PREFIX) || slug.startsWith('claude_ai_')
      return looksLikeConnector ? `${toolName} belongs to a claude.ai connector that is not enabled in Devdy.` : null
    }
    if (entry.access === 'full') return null
    const prefix = `mcp__${entry.slug}__`
    if (toolName.startsWith(prefix) && entry.readTools.has(toolName.slice(prefix.length))) return null
    return `Devdy allows only read tools of the "${entry.name}" connector. Do not retry; tell the user they can change its access in Devdy's MCP settings.`
  }

  return {
    servers,
    loaded,
    skipped,
    disallowedTools,
    needsGuard: loaded.some((e) => e.access === 'read'),
    guard,
    // The server's live list can only narrow what `read` allows: a tool that is
    // no longer marked read-only stops being one; nothing is ever added.
    narrow(status) {
      const entry = byName.get(status?.name)
      if (!entry || !Array.isArray(status.tools)) return
      for (const t of status.tools) if (!liveReadOnly(t)) entry.readTools.delete(plain(t?.name))
    },
  }
}

// PreToolUse runs before the permission mode, allow rules and canUseTool are
// looked at, in bypassPermissions and inside subagents alike; `onFailure:
// 'block'` also blocks the call when the hook itself fails.
export function guardHooks(plan) {
  return {
    PreToolUse: [{
      onFailure: 'block',
      hooks: [async (input) => {
        const reason = plan.guard(input?.tool_name, input?.mcp_server)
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

// How the connectors this session loaded really are: `[{ id, name, status }]`.
// `pending` = still connecting when the wait ended (not a failure); `missing` =
// the CLI did not load it; `skipped` = name clash (see planConnectors).
export async function sessionStatus(q, plan, waitMs, stopped) {
  const list = await pollStatus(q, (servers) => {
    const mine = new Map(servers.map((s) => [s.name, s]))
    return plan.loaded.every((e) => mine.has(e.serverName) && mine.get(e.serverName).status !== 'pending')
  }, waitMs, stopped)
  if (!list) return null
  for (const s of list) plan.narrow(s)
  const status = new Map(list.map((s) => [s.name, s.status]))
  return [
    ...plan.loaded.map((e) => ({ id: e.id, name: e.name, status: status.get(e.serverName) ?? 'missing' })),
    ...plan.skipped.map((c) => ({ id: c.id, name: c.name, status: 'skipped' })),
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
//    what a run gets. If it fails, step 1's answer stands.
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
    } catch { /* keep step 1's answer */ } finally {
      second.close()
    }
  }
  return found.map((s) => {
    const { status, tools } = real.get(s.name) ?? s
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
