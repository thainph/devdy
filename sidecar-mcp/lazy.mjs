#!/usr/bin/env node
// Devdy lazy-start wrapper for stdio MCP servers.
//
//   node lazy.mjs --cache <file> -- <command> [args...]
//
// Every run used to start every enabled MCP server, even though most sessions
// never call most of them (a playwright server is ~86 MB). This wrapper stands
// in for the real server:
//
// - With a cache recorded by an earlier run, it answers the start-up traffic —
//   `initialize`, `notifications/initialized`, `ping`, `tools/list`,
//   `prompts/list`, `resources/list`, `resources/templates/list` (and
//   `logging/setLevel`) — without starting anything.
// - The first request it can't answer (`tools/call`, `prompts/get`,
//   `resources/read`, anything unknown) starts the real server, replays the
//   client's original `initialize` + `notifications/initialized`, then forwards
//   that request and everything after it both ways, ids untouched. Once up it
//   re-lists what it served from the cache and, if that changed, rewrites the
//   cache and tells the client (`notifications/*/list_changed`).
// - Without a (matching) cache it starts the server right away, passes
//   everything through and records the answers for the next run.
//
// The cache holds only what the server answered (its initialize result and
// list results) — never env values or argv. The env reaches the child
// unchanged. Only JSON-RPC frames go to stdout; diagnostics go to stderr.
// Zero dependencies, like the rest of sidecar-mcp.

import { spawn } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import { pathToFileURL } from 'node:url'

export const CACHE_VERSION = 1

/** Requests answered from the cache (exact method + params match). */
export const LIST_METHODS = new Set([
  'tools/list',
  'prompts/list',
  'resources/list',
  'resources/templates/list',
])

const LIST_CHANGED = {
  'tools/list': 'notifications/tools/list_changed',
  'prompts/list': 'notifications/prompts/list_changed',
  'resources/list': 'notifications/resources/list_changed',
  'resources/templates/list': 'notifications/resources/list_changed',
}

const INTERNAL_PREFIX = '__devdy_lazy_'
const SHUTDOWN_GRACE_MS = 2000

/** Env var names whose values are known not to be secrets (and commonly show
 *  up in tool descriptions, e.g. a home path), skipped by the leak guard. */
const NON_SECRET_ENV = new Set([
  'PATH', 'HOME', 'USER', 'LOGNAME', 'SHELL', 'PWD', 'OLDPWD', 'TMPDIR', 'TERM',
  'LANG', 'LC_ALL', 'LC_CTYPE', 'SHLVL', 'TERM_PROGRAM', 'TERM_PROGRAM_VERSION',
  '__CF_USER_TEXT_ENCODING', 'XPC_FLAGS', 'XPC_SERVICE_NAME', 'COLORTERM',
  'DEVDY_SHIM_BIN_DIR', 'DEVDY_PROJECT_PATH', 'NODE_OPTIONS',
])

const log = (msg) => process.stderr.write(`devdy-lazy: ${msg}\n`)

/** Parse argv (without node + script). Exported for tests. */
export function parseArgs(argv) {
  if (argv[0] !== '--cache' || !argv[1] || argv[2] !== '--' || !argv[3]) return null
  return { cache: argv[1], command: argv[3], args: argv.slice(4) }
}

/** Stable JSON (sorted keys) so equal values compare equal. */
export function stable(v) {
  if (Array.isArray(v)) return `[${v.map(stable).join(',')}]`
  if (v && typeof v === 'object') {
    return `{${Object.keys(v)
      .sort()
      .map((k) => `${JSON.stringify(k)}:${stable(v[k])}`)
      .join(',')}}`
  }
  return JSON.stringify(v ?? null)
}

/** Which cached answers an `initialize` may reuse: the server may answer
 *  differently to another protocol version or other client capabilities. */
export function initSignature(params) {
  return stable({ v: params?.protocolVersion ?? null, caps: params?.capabilities ?? {} })
}

/** Cache key of a list request (method + params without `_meta`). */
export function listKey(method, params) {
  const p = { ...(params || {}) }
  delete p._meta
  return `${method} ${stable(p)}`
}

export function readCache(file) {
  try {
    const c = JSON.parse(fs.readFileSync(file, 'utf8'))
    if (c && c.version === CACHE_VERSION && c.entries && typeof c.entries === 'object') return c
  } catch {
    // missing or unreadable → no cache
  }
  return { version: CACHE_VERSION, entries: {} }
}

/** Names of env vars whose value appears in `text` (leak guard). */
export function leakedEnvNames(text, env = process.env) {
  const hits = []
  for (const [k, v] of Object.entries(env)) {
    if (NON_SECRET_ENV.has(k) || typeof v !== 'string' || v.length < 8) continue
    if (text.includes(v)) hits.push(k)
  }
  return hits
}

/** Atomic write (tmp + rename). Refuses to write when an env value would end
 *  up in the file. Returns true on success. */
export function writeCache(file, cache, env = process.env) {
  const text = JSON.stringify(cache)
  const leaked = leakedEnvNames(text, env)
  if (leaked.length) {
    log(`not caching: the answer contains the value of ${leaked.join(', ')}`)
    return false
  }
  try {
    fs.mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 })
    const tmp = `${file}.${process.pid}.${Date.now()}.tmp`
    fs.writeFileSync(tmp, text, { mode: 0o600 })
    fs.renameSync(tmp, file)
    return true
  } catch (e) {
    log(`cache write failed: ${e.code || e.message}`)
    return false
  }
}

const idKey = (id) => JSON.stringify(id)
const isRequest = (m) => m && typeof m.method === 'string' && m.id !== undefined && m.id !== null
const isNotification = (m) => m && typeof m.method === 'string' && (m.id === undefined || m.id === null)
const isResponse = (m) => m && m.method === undefined && m.id !== undefined && ('result' in m || 'error' in m)

/** Newline-delimited JSON reader over a stream. Each chunk is scanned once:
 *  only the new chunk is searched for `\n`, and a long line arriving in many
 *  chunks is joined only when its newline shows up (linear in the input, even
 *  for multi-MB frames). Returns a function that flushes the unterminated
 *  rest. Exported for tests. */
export function lineReader(stream, onLine) {
  let partial = []
  const emit = (raw) => {
    const line = raw.replace(/\r$/, '')
    if (line.trim()) onLine(line)
  }
  stream.setEncoding('utf8')
  stream.on('data', (chunk) => {
    let start = 0
    let nl
    while ((nl = chunk.indexOf('\n', start)) !== -1) {
      let line = chunk.slice(start, nl)
      start = nl + 1
      if (partial.length) {
        partial.push(line)
        line = partial.join('')
        partial = []
      }
      emit(line)
    }
    if (start < chunk.length) partial.push(chunk.slice(start))
  })
  return () => {
    const rest = partial.join('').trim()
    partial = []
    if (rest) onLine(rest)
  }
}

export class LazyProxy {
  /**
   * @param {object} o
   * @param {string} o.cacheFile
   * @param {string} o.command
   * @param {string[]} o.args
   * @param {NodeJS.ReadableStream} o.input   client → wrapper
   * @param {NodeJS.WritableStream} o.output  wrapper → client
   * @param {(code: number) => void} o.exit
   * @param {object} [o.env]
   */
  constructor(o) {
    Object.assign(this, o)
    this.env = o.env || process.env
    this.cache = readCache(o.cacheFile)
    this.entry = null // the cache entry matching this client's initialize
    this.initParams = null
    this.initSig = null
    this.initialized = false // client sent notifications/initialized
    this.child = null
    this.state = 'idle' // idle | starting | ready | exited
    this.queue = [] // client frames held while the server starts
    this.pending = new Map() // idKey → {id, method, params} forwarded to the server
    this.internal = new Map() // internal id → handler
    this.nextInternal = 1
    this.servedFromCache = new Set() // list keys answered from the cache
    this.replayLogLevel = null
    this.inputEnded = false
    this.dirty = false
  }

  start() {
    const flush = lineReader(this.input, (line) => this.onClientLine(line))
    this.input.on('end', () => {
      flush()
      this.onInputEnd()
    })
    this.output.on?.('error', () => this.shutdown(0))
  }

  // ---- client side --------------------------------------------------------

  send(msg) {
    this.write(JSON.stringify(msg))
  }

  write(line) {
    const ok = this.output.write(line + '\n')
    if (!ok && this.child?.stdout && !this.pausedForClient) {
      // Backpressure: stop reading the server until the client catches up.
      this.pausedForClient = true
      this.child.stdout.pause()
      this.output.once('drain', () => {
        this.pausedForClient = false
        this.child?.stdout?.resume()
      })
    }
  }

  reply(id, result) {
    this.send({ jsonrpc: '2.0', id, result })
  }

  replyError(id, code, message) {
    this.send({ jsonrpc: '2.0', id, error: { code, message } })
  }

  onClientLine(line) {
    let msg
    try {
      msg = JSON.parse(line)
    } catch {
      if (this.state === 'ready') this.toChild(line)
      return
    }
    if (this.state === 'ready') {
      this.trackOutgoing(msg)
      this.toChild(line)
      return
    }
    if (this.state === 'starting') {
      this.queue.push({ msg, line })
      return
    }
    if (this.state === 'exited') {
      if (isRequest(msg)) this.replyError(msg.id, -32603, 'MCP server is not running')
      return
    }
    this.handleIdle(msg, line)
  }

  /** Before the real server runs: answer from the cache or start it. */
  handleIdle(msg, line) {
    if (isRequest(msg) && msg.method === 'initialize') {
      this.initParams = msg.params || {}
      this.initSig = initSignature(this.initParams)
      const entry = this.cache.entries[this.initSig]
      if (entry && entry.initialize) {
        this.entry = entry
        this.reply(msg.id, entry.initialize)
        return
      }
      // No usable cache: run the server now and record its answers.
      this.queue.push({ msg, line })
      this.spawnChild({ replay: false })
      return
    }
    if (isNotification(msg)) {
      if (msg.method === 'notifications/initialized') this.initialized = true
      // Anything else (cancelled, roots/list_changed…) concerns state the
      // server doesn't have yet; it asks for roots itself when it starts.
      return
    }
    if (isRequest(msg) && this.entry) {
      if (msg.method === 'ping') return this.reply(msg.id, {})
      if (msg.method === 'logging/setLevel') {
        this.replayLogLevel = msg.params
        return this.reply(msg.id, {})
      }
      if (LIST_METHODS.has(msg.method)) {
        const key = listKey(msg.method, msg.params)
        const hit = this.entry.lists?.[key]
        if (hit !== undefined) {
          this.servedFromCache.add(key)
          return this.reply(msg.id, hit)
        }
      }
    }
    if (isResponse(msg)) return // nothing asked yet
    // Needs the real server.
    this.queue.push({ msg, line })
    this.spawnChild({ replay: !!this.entry })
  }

  /** Remember client requests sent to the server (for errors on a crash and
   *  for recording list answers). */
  trackOutgoing(msg) {
    if (isRequest(msg)) {
      this.pending.set(idKey(msg.id), { id: msg.id, method: msg.method, params: msg.params })
      if (msg.method === 'initialize' && !this.initParams) {
        this.initParams = msg.params || {}
        this.initSig = initSignature(this.initParams)
      }
    }
  }

  onInputEnd() {
    this.inputEnded = true
    if (this.state === 'idle' || this.state === 'exited') return this.exit(0)
    if (this.state === 'ready') this.closeChild()
    // starting: closed once the queue is flushed
  }

  // ---- server side --------------------------------------------------------

  spawnChild({ replay }) {
    this.state = 'starting'
    let child
    try {
      child = spawn(this.command, this.args, { stdio: ['pipe', 'pipe', 'inherit'], env: this.env })
    } catch (e) {
      return this.onChildGone(`failed to start: ${e.code || e.message}`, 1)
    }
    this.child = child
    child.on('error', (e) => this.onChildGone(`failed to start: ${e.code || e.message}`, 1))
    child.on('exit', (code, signal) => this.onChildGone(signal ? `exited on ${signal}` : `exited with code ${code}`, code ?? 1))
    child.stdin.on('error', () => {}) // EPIPE when it dies; handled by 'exit'
    const flush = lineReader(child.stdout, (line) => this.onChildLine(line))
    child.stdout.on('end', flush)

    if (!replay) return this.becomeReady()
    // Replay the handshake the client already did against the cache.
    this.internalRequest('initialize', this.initParams, (resp) => {
      if (resp.error) {
        log(`server rejected the replayed initialize: ${resp.error.message || 'error'}`)
        this.dropCacheEntry()
      } else if (stable(resp.result) !== stable(this.entry.initialize)) {
        // Different server now: the next run records afresh.
        this.dropCacheEntry()
      }
      if (this.initialized) this.toChild(JSON.stringify({ jsonrpc: '2.0', method: 'notifications/initialized' }))
      if (this.replayLogLevel) this.internalRequest('logging/setLevel', this.replayLogLevel, () => {})
      this.becomeReady()
      this.revalidate()
    })
  }

  becomeReady() {
    if (this.state !== 'starting') return
    this.state = 'ready'
    const queued = this.queue
    this.queue = []
    for (const { msg, line } of queued) {
      this.trackOutgoing(msg)
      this.toChild(line)
    }
    if (this.inputEnded) this.closeChild()
  }

  toChild(line) {
    const stdin = this.child?.stdin
    if (!stdin || stdin.destroyed) return
    const ok = stdin.write(line + '\n')
    if (!ok && !this.pausedForChild) {
      // Backpressure: stop reading the client until the server catches up.
      this.pausedForChild = true
      this.input.pause()
      stdin.once('drain', () => {
        this.pausedForChild = false
        this.input.resume()
      })
    }
  }

  internalRequest(method, params, onResponse) {
    const id = `${INTERNAL_PREFIX}${this.nextInternal++}`
    this.internal.set(id, onResponse)
    const msg = { jsonrpc: '2.0', id, method }
    if (params !== undefined) msg.params = params
    this.toChild(JSON.stringify(msg))
  }

  onChildLine(line) {
    let msg
    try {
      msg = JSON.parse(line)
    } catch {
      this.write(line)
      return
    }
    if (isResponse(msg) && typeof msg.id === 'string' && this.internal.has(msg.id)) {
      const handler = this.internal.get(msg.id)
      this.internal.delete(msg.id)
      handler(msg)
      return
    }
    if (isResponse(msg)) {
      const req = this.pending.get(idKey(msg.id))
      if (req) {
        this.pending.delete(idKey(msg.id))
        this.record(req, msg)
      }
    }
    this.write(line)
  }

  /** Record answers the cache can serve next time. */
  record(req, resp) {
    if (!('result' in resp)) return
    if (req.method === 'initialize') {
      this.initSig = initSignature(req.params || {})
      const entry = (this.cache.entries[this.initSig] = { initialize: resp.result, lists: {} })
      this.entry = entry
      this.dirty = true
    } else if (LIST_METHODS.has(req.method) && this.entry) {
      const key = listKey(req.method, req.params)
      if (stable(this.entry.lists[key]) === stable(resp.result)) return
      this.entry.lists[key] = resp.result
      this.dirty = true
    } else {
      return
    }
    // Only worth caching once there's a list to serve too.
    if (Object.keys(this.entry.lists).length) this.saveCache()
  }

  saveCache() {
    if (!this.dirty) return
    this.dirty = false
    writeCache(this.cacheFile, readMerge(this.cacheFile, this.initSig, this.entry), this.env)
  }

  dropCacheEntry() {
    if (!this.initSig) return
    const disk = readCache(this.cacheFile)
    delete disk.entries[this.initSig]
    delete this.cache.entries[this.initSig]
    writeCache(this.cacheFile, disk, this.env)
  }

  /** After a lazy start: list again what the cache answered; when it differs,
   *  update the cache and tell the client its list changed. */
  revalidate() {
    if (!this.entry) return
    const changed = new Set()
    for (const key of this.servedFromCache) {
      const sp = key.indexOf(' ')
      const method = key.slice(0, sp)
      const params = JSON.parse(key.slice(sp + 1))
      this.internalRequest(method, Object.keys(params).length ? params : undefined, (resp) => {
        if (!('result' in resp)) return
        if (stable(resp.result) !== stable(this.entry.lists[key])) {
          this.entry.lists[key] = resp.result
          this.dirty = true
          this.saveCache()
          const note = LIST_CHANGED[method]
          if (note && !changed.has(note)) {
            changed.add(note)
            this.send({ jsonrpc: '2.0', method: note })
          }
        }
      })
    }
  }

  onChildGone(reason, code) {
    if (this.state === 'exited') return
    const wasStarting = this.state === 'starting'
    this.state = 'exited'
    if (!this.inputEnded) log(`MCP server ${reason}`)
    const msg = `MCP server ${reason}`
    for (const { id } of this.pending.values()) this.replyError(id, -32603, msg)
    this.pending.clear()
    for (const { msg: m } of this.queue) if (isRequest(m)) this.replyError(m.id, -32603, msg)
    this.queue = []
    this.internal.clear()
    if (wasStarting && !this.inputEnded) log('giving up')
    this.exit(this.inputEnded ? 0 : code || 1)
  }

  closeChild() {
    const child = this.child
    if (!child) return this.exit(0)
    try {
      child.stdin.end()
    } catch {
      // already gone
    }
    const t = setTimeout(() => {
      try {
        child.kill('SIGTERM')
      } catch {
        // already gone
      }
    }, SHUTDOWN_GRACE_MS)
    t.unref?.()
  }

  shutdown(signalCode) {
    if (this.child && this.state !== 'exited') {
      try {
        this.child.kill('SIGTERM')
      } catch {
        // already gone
      }
    }
    this.exit(signalCode)
  }
}

/** Merge one entry into the cache as it is on disk now (another run may have
 *  written other entries meanwhile). */
function readMerge(file, sig, entry) {
  const disk = readCache(file)
  disk.entries[sig] = entry
  return disk
}

function main() {
  const parsed = parseArgs(process.argv.slice(2))
  if (!parsed) {
    log('usage: lazy.mjs --cache <file> -- <command> [args...]')
    process.exit(2)
  }
  let exiting = false
  const exit = (code) => {
    if (exiting) return
    exiting = true
    // Let stdout drain before leaving.
    if (process.stdout.writableLength) process.stdout.once('drain', () => process.exit(code))
    else process.exit(code)
  }
  const proxy = new LazyProxy({
    cacheFile: parsed.cache,
    command: parsed.command,
    args: parsed.args,
    input: process.stdin,
    output: process.stdout,
    exit,
  })
  for (const [sig, n] of [['SIGINT', 2], ['SIGTERM', 15], ['SIGHUP', 1]]) {
    process.on(sig, () => proxy.shutdown(128 + n))
  }
  proxy.start()
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) main()
