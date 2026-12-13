// Real-model regression test: in acceptEdits mode, out-of-workspace actions
// must still route to Devdy as _devdy_permission_request (not auto-approved by
// codex's Guardian reviewer). Covers: new thread (turn 1), second turn on the
// same thread, and resumed thread.
//
// Requires: codex CLI logged in (ChatGPT auth + network). CI skips this test.
import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'
import { mkdtempSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { codexEnv } from '../scripts/engine-paths.mjs'

const here = dirname(fileURLToPath(import.meta.url))

// Network access (curl) triggers an approval request on both 0.165 and 0.177:
// codex auto-runs the first attempt (which fails in the sandbox), then requests
// approval before retrying. With approvalsReviewer='user' (our fix), that
// approval reaches Devdy. Without it on 0.177, Guardian would auto-approve.
const PROMPT = 'Run: curl -sI https://example.com'

// Stop as soon as the permission request is seen — we don't need the turn to
// finish, and waiting adds 60-120s of model round-trip time.
const PHASE_TIMEOUT_MS = 120_000

function phase(env) {
  return new Promise((resolve) => {
    const work = mkdtempSync(join(tmpdir(), 'devdy-codex-ae-'))
    const childEnv = { ...codexEnv(), ...process.env }
    delete childEnv.DEVDY_RESUME_SESSION
    const child = spawn('node', [join(here, 'index.mjs')], {
      cwd: work,
      stdio: ['pipe', 'pipe', 'pipe'],
      env: { ...childEnv, DEVDY_PERMISSION_MODE: 'acceptEdits', ...env },
    })
    let buf = '', threadId = null, sawPermission = false, finished = false
    const finish = () => {
      if (finished) return
      finished = true
      try { child.kill() } catch {}
      resolve({ sawPermission, threadId })
    }
    child.stdout.on('data', (c) => {
      buf += c.toString()
      let nl
      while ((nl = buf.indexOf('\n')) >= 0) {
        const line = buf.slice(0, nl).trim(); buf = buf.slice(nl + 1)
        if (!line) continue
        let m; try { m = JSON.parse(line) } catch { continue }
        if (m.type === 'system') threadId = m.session_id
        if (m.type === '_devdy_ready') threadId = threadId || m.threadId
        if (m.type === '_devdy_permission_request') {
          sawPermission = true
          child.stdin.write(JSON.stringify({ type: 'permission_response', requestId: m.requestId, decision: 'deny' }) + '\n')
          // We have the evidence: permission reached Devdy. Stop here.
          setTimeout(finish, 300)
        }
        if (m.type === '_devdy_error') { console.error('[error]', m.error) }
      }
    })
    child.stderr.on('data', (d) => process.stderr.write('[e]' + d))
    child.on('exit', finish)
    child.stdin.write(JSON.stringify({ type: 'prompt', text: PROMPT }) + '\n')
    setTimeout(finish, PHASE_TIMEOUT_MS)
  })
}

console.log('phase 1: new thread, first turn')
const p1 = await phase({})
console.log('  threadId:', p1.threadId, '| gotPermission:', p1.sawPermission)

console.log('phase 2: second turn / resume — same thread, fresh sidecar')
const p2 = await phase({ DEVDY_RESUME_SESSION: p1.threadId })
console.log('  threadId:', p2.threadId, '| gotPermission:', p2.sawPermission)

console.log('phase 3: explicit resume — another fresh sidecar')
const p3 = await phase({ DEVDY_RESUME_SESSION: p1.threadId })
console.log('  threadId:', p3.threadId, '| gotPermission:', p3.sawPermission)

const pass = p1.sawPermission && p2.sawPermission && p3.sawPermission
console.log('\n──────── RESULT ────────')
console.log({ p1: p1.sawPermission, p2: p2.sawPermission, p3: p3.sawPermission, pass })
console.log(`VERDICT: ${pass ? 'PASS ✅' : 'FAIL ❌'}`)
process.exit(pass ? 0 : 1)
