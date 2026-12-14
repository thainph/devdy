// When the codex app-server reports requiresOpenaiAuth the sidecar must emit
// _devdy_error with code "codex_not_logged_in" and exit cleanly.
import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'
import { mkdtempSync } from 'node:fs'
import { tmpdir } from 'node:os'
import assert from 'node:assert/strict'

const here = dirname(fileURLToPath(import.meta.url))
const work = mkdtempSync(join(tmpdir(), 'devdy-codex-not-logged-in-'))

const childEnv = { ...process.env }
delete childEnv.DEVDY_RESUME_SESSION
const child = spawn('node', [join(here, 'index.mjs')], {
  cwd: work,
  stdio: ['pipe', 'pipe', 'pipe'],
  env: {
    ...childEnv,
    DEVDY_CODEX_PATH: join(here, 'test-fixture-app-server.mjs'),
    DEVDY_FIXTURE_NOT_LOGGED_IN: '1',
  },
})

let buffer = ''
let errorMsg = null
let errorCode = null
let finished = false

function finish(exitCode) {
  if (finished) return
  finished = true
  try { child.kill() } catch {}
  assert.ok(errorCode === 'codex_not_logged_in',
    `expected error code "codex_not_logged_in", got: ${JSON.stringify(errorCode)}, error: ${errorMsg}`)
  console.log('ok   not-logged-in emits _devdy_error code=codex_not_logged_in')
  process.exit(0)
}

child.stdout.on('data', (chunk) => {
  buffer += chunk.toString()
  let newline
  while ((newline = buffer.indexOf('\n')) >= 0) {
    const line = buffer.slice(0, newline).trim()
    buffer = buffer.slice(newline + 1)
    if (!line) continue
    let msg
    try { msg = JSON.parse(line) } catch { continue }
    if (msg.type === '_devdy_error') {
      errorMsg = msg.error
      errorCode = msg.code ?? null
    }
    if (msg.type === '_devdy_closed') finish(msg.code ?? 0)
  }
})

child.stderr.on('data', (c) => process.stderr.write(c))
child.on('exit', (code) => finish(code ?? 1))

setTimeout(() => {
  console.error('TIMEOUT: no _devdy_closed received')
  process.exit(1)
}, 10_000)
