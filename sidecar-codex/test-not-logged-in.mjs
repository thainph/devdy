// Two cases for the account/read auth check:
// 1. requiresOpenaiAuth:true + account:null  → _devdy_error code=codex_not_logged_in
// 2. requiresOpenaiAuth:true + account:{...} → no error (normal session proceeds)
import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'
import { mkdtempSync } from 'node:fs'
import { tmpdir } from 'node:os'
import assert from 'node:assert/strict'

const here = dirname(fileURLToPath(import.meta.url))

function runSession(extraEnv) {
  const work = mkdtempSync(join(tmpdir(), 'devdy-codex-auth-'))
  const childEnv = { ...process.env }
  delete childEnv.DEVDY_RESUME_SESSION
  return new Promise((resolve) => {
    const child = spawn('node', [join(here, 'index.mjs')], {
      cwd: work,
      stdio: ['pipe', 'pipe', 'pipe'],
      env: { ...childEnv, DEVDY_CODEX_PATH: join(here, 'test-fixture-app-server.mjs'), ...extraEnv },
    })
    const timer = setTimeout(() => { child.kill('SIGKILL'); resolve({ errorCode: 'TIMEOUT' }) }, 10_000)
    let buf = '', errorCode = null, errorMsg = null, sawReady = false
    child.stdout.on('data', (chunk) => {
      buf += chunk.toString()
      let nl
      while ((nl = buf.indexOf('\n')) >= 0) {
        const line = buf.slice(0, nl).trim()
        buf = buf.slice(nl + 1)
        if (!line) continue
        let msg
        try { msg = JSON.parse(line) } catch { continue }
        if (msg.type === '_devdy_error') { errorCode = msg.code ?? null; errorMsg = msg.error }
        if (msg.type === '_devdy_ready') { sawReady = true; child.stdin.end() }
        if (msg.type === '_devdy_closed') {
          clearTimeout(timer)
          child.kill()
          resolve({ errorCode, errorMsg, sawReady })
        }
      }
    })
    child.stderr.on('data', () => {})
    child.on('exit', () => { clearTimeout(timer); resolve({ errorCode, errorMsg, sawReady }) })
  })
}

// Case 1: not logged in (account: null) → codex_not_logged_in
{
  const r = await runSession({ DEVDY_FIXTURE_NOT_LOGGED_IN: '1' })
  assert.equal(r.errorCode, 'codex_not_logged_in',
    `expected codex_not_logged_in, got ${JSON.stringify(r.errorCode)}: ${r.errorMsg}`)
  assert.ok(!r.sawReady, '_devdy_ready must not be emitted when not logged in')
  console.log('ok   account:null + requiresOpenaiAuth:true → codex_not_logged_in')
}

// Case 2: logged in (account: {...}, requiresOpenaiAuth: true) → no error, session starts
{
  const r = await runSession({})
  assert.ok(r.errorCode !== 'codex_not_logged_in',
    `should NOT emit codex_not_logged_in when account is present, got ${JSON.stringify(r.errorCode)}`)
  assert.ok(r.sawReady, '_devdy_ready must be emitted for a logged-in session')
  console.log('ok   account:{...} + requiresOpenaiAuth:true → session proceeds normally')
}

// Case 3: account/read never replies (app-server hang) → codex_app_server_failed
{
  const r = await runSession({
    DEVDY_FIXTURE_ACCOUNT_READ_HANG: '1',
    DEVDY_CODEX_ACCOUNT_READ_TIMEOUT_MS: '200',
  })
  assert.equal(r.errorCode, 'codex_app_server_failed',
    `expected codex_app_server_failed, got ${JSON.stringify(r.errorCode)}: ${r.errorMsg}`)
  assert.ok(!r.sawReady, '_devdy_ready must not be emitted when app-server hangs')
  console.log('ok   account/read hang → codex_app_server_failed')
}

// Case 4: account/read returns -32601 (method not found) → session proceeds normally
{
  const r = await runSession({ DEVDY_FIXTURE_ACCOUNT_READ_METHOD_NOT_FOUND: '1' })
  assert.ok(r.errorCode !== 'codex_app_server_failed',
    `should NOT emit codex_app_server_failed for -32601, got ${JSON.stringify(r.errorCode)}: ${r.errorMsg}`)
  assert.ok(r.sawReady, '_devdy_ready must be emitted when account/read returns -32601')
  console.log('ok   account/read -32601 (method not found) → session proceeds normally')
}

console.log('\nall 4 passed')
