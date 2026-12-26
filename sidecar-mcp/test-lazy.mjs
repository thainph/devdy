// Tests for lazy.mjs (lazy-start wrapper for stdio MCP servers), against a
// fake server. Run: (cd sidecar-mcp && node test-lazy.mjs)
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { PassThrough } from 'node:stream'
import { initSignature, leakedEnvNames, lineReader, listKey, parseArgs, stable } from './lazy.mjs'

const here = path.dirname(fileURLToPath(import.meta.url))
const LAZY = path.join(here, 'lazy.mjs')
const FAKE = path.join(here, 'test-fixtures', 'fake-mcp-server.mjs')
const SECRET = 'sk-test-0123456789abcdef'

function tmp() {
  return fs.mkdtempSync(path.join(os.tmpdir(), 'devdy-lazy-'))
}

/** Start the wrapper; returns helpers to talk JSON-RPC to it. */
function start(dir, extraEnv = {}) {
  const cache = path.join(dir, 'cache', 'srv.json')
  const spawnLog = path.join(dir, 'spawns.log')
  const child = spawn(process.execPath, [LAZY, '--cache', cache, '--', process.execPath, FAKE], {
    stdio: ['pipe', 'pipe', 'pipe'],
    env: { ...process.env, FAKE_SPAWN_LOG: spawnLog, MY_API_KEY: SECRET, ...extraEnv },
  })
  const frames = []
  const waiters = []
  let buf = ''
  child.stdout.setEncoding('utf8')
  child.stdout.on('data', (c) => {
    buf += c
    let nl
    while ((nl = buf.indexOf('\n')) !== -1) {
      const m = JSON.parse(buf.slice(0, nl))
      buf = buf.slice(nl + 1)
      frames.push(m)
      for (const w of [...waiters]) {
        if (w.pred(m)) {
          waiters.splice(waiters.indexOf(w), 1)
          w.resolve(m)
        }
      }
    }
  })
  let stderr = ''
  child.stderr.on('data', (c) => (stderr += c))
  const exited = new Promise((r) => child.on('exit', (code) => r(code)))
  const next = (pred, ms = 5000) =>
    new Promise((resolve, reject) => {
      const hit = frames.find(pred)
      if (hit) return resolve(hit)
      const w = { pred, resolve }
      waiters.push(w)
      setTimeout(() => reject(new Error(`timeout; frames=${JSON.stringify(frames)} stderr=${stderr}`)), ms).unref()
    })
  const send = (m) => child.stdin.write(JSON.stringify({ jsonrpc: '2.0', ...m }) + '\n')
  const request = (id, method, params) => {
    send({ id, method, params })
    return next((m) => m.id === id && m.method === undefined)
  }
  const spawns = () => (fs.existsSync(spawnLog) ? fs.readFileSync(spawnLog, 'utf8').trim().split('\n').length : 0)
  return { child, cache, frames, next, send, request, spawns, exited, stderr: () => stderr }
}

const INIT = { protocolVersion: '2025-06-18', capabilities: { roots: {} }, clientInfo: { name: 'test-client', version: '1' } }

async function handshake(w, id = 1) {
  const init = await w.request(id, 'initialize', INIT)
  w.send({ method: 'notifications/initialized' })
  const list = await w.request(id + 1, 'tools/list', {})
  return { init, list }
}

async function close(w) {
  w.child.stdin.end()
  return w.exited
}

/** Wait until the cache file has a tools/list entry (written asynchronously). */
async function cacheReady(file) {
  for (let i = 0; i < 100; i++) {
    try {
      const c = JSON.parse(fs.readFileSync(file, 'utf8'))
      if (Object.values(c.entries).some((e) => Object.keys(e.lists).length)) return c
    } catch {
      // not yet
    }
    await new Promise((r) => setTimeout(r, 20))
  }
  throw new Error('cache never written')
}

test('parseArgs', () => {
  assert.deepEqual(parseArgs(['--cache', 'f', '--', 'node', 'a', '-x']), { cache: 'f', command: 'node', args: ['a', '-x'] })
  assert.equal(parseArgs(['--cache', 'f', 'node']), null)
  assert.equal(parseArgs([]), null)
})

test('helpers: stable keys, list keys, init signature', () => {
  assert.equal(stable({ b: 1, a: [2, { d: 1, c: 2 }] }), '{"a":[2,{"c":2,"d":1}],"b":1}')
  assert.equal(listKey('tools/list', { _meta: { x: 1 } }), listKey('tools/list', undefined))
  assert.notEqual(listKey('tools/list', { cursor: 'a' }), listKey('tools/list', {}))
  assert.notEqual(initSignature({ protocolVersion: '1' }), initSignature({ protocolVersion: '2' }))
  assert.equal(initSignature({ ...INIT, clientInfo: { name: 'x' } }), initSignature(INIT))
  assert.deepEqual(leakedEnvNames(`a ${SECRET} b`, { MY_API_KEY: SECRET, HOME: '/Users/someone' }), ['MY_API_KEY'])
  assert.deepEqual(leakedEnvNames('/Users/someone/x', { HOME: '/Users/someone' }), [])
})

test('lineReader: multi-MB lines split over many chunks, CRLF, multi-byte chars, unterminated tail', () => {
  const s = new PassThrough()
  const lines = []
  const flush = lineReader(s, (l) => lines.push(l))
  // An 8 MB frame in 16 KB chunks, a split multi-byte character, then a short line.
  const big = JSON.stringify({ jsonrpc: '2.0', id: 1, result: { text: 'x'.repeat(8 * 1024 * 1024) + 'é' } })
  const bytes = Buffer.from(`${big}\r\n{"id":2}\n\n{"id":3}`)
  const t0 = Date.now()
  for (let i = 0; i < bytes.length; i += 16 * 1024) s.write(bytes.subarray(i, i + 16 * 1024))
  s.end()
  return new Promise((resolve) => s.on('end', resolve)).then(() => {
    flush()
    const ms = Date.now() - t0
    assert.equal(lines.length, 3)
    assert.equal(lines[0], big, 'CR stripped, line intact')
    assert.deepEqual(JSON.parse(lines[1]), { id: 2 })
    assert.deepEqual(JSON.parse(lines[2]), { id: 3 }, 'tail flushed at end')
    // The old buffer-concat + rescan reader was quadratic here (minutes);
    // linear scanning takes well under a second.
    assert.ok(ms < 5000, `took ${ms} ms`)
  })
})

test('a multi-MB tools/call request passes through the wrapper', async () => {
  const dir = tmp()
  const w = start(dir)
  await handshake(w)
  const pad = 'y'.repeat(4 * 1024 * 1024)
  const call = await w.request('big', 'tools/call', { name: 'echo', arguments: { pad } })
  assert.equal(call.id, 'big')
  assert.equal(JSON.parse(call.result.content[0].text).name, 'echo')
  assert.equal(await close(w), 0)
})

test('no cache: spawns eagerly, passes through, records the cache without env values', async () => {
  const dir = tmp()
  const w = start(dir)
  const { init, list } = await handshake(w)
  assert.equal(init.result.serverInfo.name, 'fake')
  assert.equal(list.result.tools[0].name, 'echo')
  assert.equal(w.spawns(), 1)
  const cache = await cacheReady(w.cache)
  const text = fs.readFileSync(w.cache, 'utf8')
  assert.ok(!text.includes(SECRET), 'cache must not contain env values')
  assert.ok(!text.includes(FAKE), 'cache must not contain argv')
  const entry = cache.entries[initSignature(INIT)]
  assert.equal(entry.initialize.serverInfo.name, 'fake')
  assert.deepEqual(entry.lists[listKey('tools/list', {})], list.result)
  assert.equal(await close(w), 0)
})

test('cached: initialize + lists answered without spawning; tools/call spawns, replays handshake, keeps ids', async () => {
  const dir = tmp()
  const first = start(dir)
  await handshake(first)
  await cacheReady(first.cache)
  await close(first)
  fs.rmSync(path.join(dir, 'spawns.log'))

  const w = start(dir)
  const { init, list } = await handshake(w, 10)
  assert.equal(init.id, 10)
  assert.equal(init.result.serverInfo.name, 'fake')
  assert.equal(list.id, 11)
  assert.equal(list.result.tools[0].name, 'echo')
  const ping = await w.request('p-1', 'ping')
  assert.deepEqual(ping.result, {})
  await new Promise((r) => setTimeout(r, 150))
  assert.equal(w.spawns(), 0, 'cached start must not spawn the server')

  const call = await w.request('call-42', 'tools/call', { name: 'echo', arguments: {} })
  assert.equal(call.id, 'call-42')
  const body = JSON.parse(call.result.content[0].text)
  assert.equal(body.initialized, true, 'notifications/initialized replayed')
  assert.equal(body.clientInfo, 'test-client', 'original initialize params replayed')
  assert.equal(w.spawns(), 1)
  // Internal frames never reach the client.
  assert.ok(!w.frames.some((f) => String(f.id).startsWith('__devdy_lazy_')))
  assert.equal(w.frames.filter((f) => f.result?.serverInfo).length, 1, 'only one initialize answer')
  assert.equal(await close(w), 0)
})

test('server→client notifications and requests are forwarded both ways', async () => {
  const dir = tmp()
  const first = start(dir)
  await handshake(first)
  await cacheReady(first.cache)
  await close(first)

  const w = start(dir)
  await handshake(w)
  w.send({ id: 7, method: 'tools/call', params: { name: 'echo', arguments: { mode: 'notify' } } })
  await w.next((m) => m.method === 'notifications/tools/list_changed')
  await w.next((m) => m.method === 'notifications/progress')
  const req = await w.next((m) => m.method === 'sampling/createMessage')
  assert.equal(req.id, 'srv-1')
  w.send({ id: 'srv-1', result: { text: 'hi' } })
  const done = await w.next((m) => m.id === 7)
  assert.equal(done.result.content[0].text, 'sampled:hi')
  assert.equal(await close(w), 0)
})

test('stale cache: tools changed → cache rewritten and list_changed sent', async () => {
  const dir = tmp()
  const first = start(dir)
  await handshake(first)
  await cacheReady(first.cache)
  await close(first)

  const w = start(dir, { FAKE_TOOLS: 'echo,extra' })
  const { list } = await handshake(w)
  assert.equal(list.result.tools.length, 1, 'served from the (stale) cache')
  await w.request(5, 'tools/call', { name: 'echo', arguments: {} })
  await w.next((m) => m.method === 'notifications/tools/list_changed')
  const fresh = await w.request(6, 'tools/list', {})
  assert.equal(fresh.result.tools.length, 2)
  for (let i = 0; i < 50; i++) {
    const c = JSON.parse(fs.readFileSync(w.cache, 'utf8'))
    if (c.entries[initSignature(INIT)].lists[listKey('tools/list', {})].tools.length === 2) break
    await new Promise((r) => setTimeout(r, 20))
  }
  const c = JSON.parse(fs.readFileSync(w.cache, 'utf8'))
  assert.equal(c.entries[initSignature(INIT)].lists[listKey('tools/list', {})].tools.length, 2)
  await close(w)
})

test('child crash: pending requests get JSON-RPC errors and the wrapper exits', async () => {
  const dir = tmp()
  const first = start(dir)
  await handshake(first)
  await cacheReady(first.cache)
  await close(first)

  const w = start(dir)
  await handshake(w)
  await w.request(20, 'tools/call', { name: 'echo', arguments: {} })
  w.send({ id: 21, method: 'tools/call', params: { name: 'echo', arguments: { mode: 'hang' } } })
  w.send({ id: 22, method: 'tools/call', params: { name: 'echo', arguments: { mode: 'crash' } } })
  const e21 = await w.next((m) => m.id === 21)
  const e22 = await w.next((m) => m.id === 22)
  assert.equal(e21.error.code, -32603)
  assert.equal(e22.error.code, -32603)
  assert.match(e21.error.message, /exited with code 3/)
  assert.notEqual(await w.exited, 0)
})

test('a server that fails to start errors the queued request', async () => {
  const dir = tmp()
  const cache = path.join(dir, 'c.json')
  const child = spawn(process.execPath, [LAZY, '--cache', cache, '--', '/nonexistent/mcp-server'], { stdio: ['pipe', 'pipe', 'pipe'] })
  let out = ''
  child.stdout.on('data', (c) => (out += c))
  child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'initialize', params: INIT }) + '\n')
  const code = await new Promise((r) => child.on('exit', r))
  assert.notEqual(code, 0)
  const resp = JSON.parse(out.trim().split('\n')[0])
  assert.equal(resp.id, 1)
  assert.match(resp.error.message, /failed to start/)
})

test('another client capability set does not reuse the cache', async () => {
  const dir = tmp()
  const first = start(dir)
  await handshake(first)
  await cacheReady(first.cache)
  await close(first)
  fs.rmSync(path.join(dir, 'spawns.log'))

  const w = start(dir)
  await w.request(1, 'initialize', { ...INIT, capabilities: { elicitation: {} } })
  assert.equal(w.spawns(), 1)
  await close(w)
})

test('a server answer containing an env value is never cached', async () => {
  const dir = tmp()
  const w = start(dir, { FAKE_LEAK_ENV: 'MY_API_KEY' })
  await handshake(w)
  await new Promise((r) => setTimeout(r, 200))
  assert.ok(!fs.existsSync(w.cache) || !fs.readFileSync(w.cache, 'utf8').includes(SECRET))
  assert.match(w.stderr(), /not caching: .*MY_API_KEY/)
  assert.ok(!w.stderr().includes(SECRET), 'stderr must not carry the value')
  await close(w)
})

test('stdin close before anything runs exits cleanly without spawning', async () => {
  const dir = tmp()
  const w = start(dir)
  assert.equal(await close(w), 0)
  assert.equal(w.spawns(), 0)
})
