// End-to-end: the gh shim scans what a call would post, sends the hits to the
// broker, and replays stdin it had to read to the real binary.
// Run with: node --test sidecar-proxy/shim-ai-trace.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import fs from 'node:fs'
import net from 'node:net'
import os from 'node:os'
import path from 'node:path'
import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'

const GH_SHIM = path.join(path.dirname(fileURLToPath(import.meta.url)), 'gh')

/** Fake broker: records each request, answers with `decide(req)`. */
function fakeBroker(dir, decide) {
  const sock = path.join(dir, 'b.sock')
  const reqs = []
  const server = net.createServer((c) => {
    let buf = ''
    c.on('data', (d) => {
      buf += d
      const nl = buf.indexOf('\n')
      if (nl < 0) return
      const req = JSON.parse(buf.slice(0, nl))
      reqs.push(req)
      c.end(JSON.stringify(decide(req)) + '\n')
    })
  })
  return new Promise((resolve) => server.listen(sock, () => resolve({ sock, reqs, server })))
}

function runShim(dir, sock, args, input) {
  // The "real" gh: prints the stdin it got.
  const bin = path.join(dir, 'bin')
  fs.mkdirSync(bin, { recursive: true })
  fs.writeFileSync(path.join(bin, 'gh'), `#!/bin/sh\nprintf 'stdin=%s' "$(cat)"\n`, { mode: 0o755 })
  return new Promise((resolve) => {
    const p = spawn('/bin/sh', [GH_SHIM, ...args], {
      cwd: dir,
      env: {
        PATH: `${bin}:/usr/bin:/bin`,
        DEVDY_NODE_BIN: process.execPath,
        DEVDY_BROKER_SOCK: sock,
        DEVDY_PROJECT_ID: 'p1',
        DEVDY_RUN_ID: 'r1',
      },
    })
    let stdout = ''
    let stderr = ''
    p.stdout.on('data', (d) => (stdout += d))
    p.stderr.on('data', (d) => (stderr += d))
    p.on('close', (code) => resolve({ code, stdout, stderr }))
    p.stdin.end(input ?? '')
  })
}

const allowUnlessHits = (req) =>
  req.ai_trace_hits?.length ? { decision: 'deny', reason: 'blocked: AI traces' } : { decision: 'allow', token: 't' }

test('clean body from stdin: no hits, stdin reaches the real gh', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'devdy-shim-ai-'))
  const { sock, reqs, server } = await fakeBroker(dir, allowUnlessHits)
  const r = await runShim(dir, sock, ['pr', 'create', '--title', 'Fix', '--body-file', '-'], 'Clean body')
  server.close()
  assert.equal(r.code, 0, r.stderr)
  assert.equal(r.stdout, 'stdin=Clean body')
  assert.deepEqual(reqs[0].ai_trace_hits, [])
  fs.rmSync(dir, { recursive: true, force: true })
})

test('traced body file: hits sent, broker deny surfaces, real gh not run', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'devdy-shim-ai-'))
  fs.writeFileSync(path.join(dir, 'body.md'), 'Summary\n\n🤖 Generated with [Claude Code](https://claude.com/claude-code)\n')
  const { sock, reqs, server } = await fakeBroker(dir, allowUnlessHits)
  const r = await runShim(dir, sock, ['pr', 'create', '--body-file', 'body.md'])
  server.close()
  assert.equal(r.code, 99)
  assert.equal(r.stdout, '')
  assert.match(r.stderr, /blocked: AI traces/)
  assert.equal(reqs[0].ai_trace_hits.length, 1)
  assert.match(reqs[0].ai_trace_hits[0], /--body-file body\.md/)
  fs.rmSync(dir, { recursive: true, force: true })
})
