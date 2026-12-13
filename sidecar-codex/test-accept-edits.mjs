// Real-model regression test: in acceptEdits mode, out-of-workspace actions
// must still route to Devdy as _devdy_permission_request (not auto-approved by
// codex's Guardian reviewer). Covers:
//   phase 1: new thread, first turn
//   phase 2: second turn on the SAME process (stdin send, not a fresh sidecar)
//   phase 3: explicit resume with a fresh sidecar
//
// Phase 1 and 2 share one sidecar process — phase 2 sends a second prompt via
// stdin after phase 1's turn completes. This proves that the same thread stays
// active between turns and the thread ID is stable across both turns.
// Phase 3 creates a fresh sidecar with DEVDY_RESUME_SESSION, asserting that the
// resumed thread ID matches the one captured in phase 1.
//
// Requires: codex CLI logged in (ChatGPT auth + network). CI skips this test.
import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'
import { mkdtempSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { codexEnv } from '../scripts/engine-paths.mjs'

const here = dirname(fileURLToPath(import.meta.url))

// Network access triggers an approval request on acceptEdits because Guardian
// is overridden with approvalsReviewer='user'. We stop as soon as we see it —
// no need to wait for the full model round-trip.
const PROMPT = 'Run: curl -sI https://example.com'
const PHASE_TIMEOUT_MS = 120_000

// Run phases 1 and 2 on the SAME sidecar process.
// Phase 1: first turn → wait for _devdy_permission_request → deny → wait for
//   turn completion (result/_devdy_done) → capture threadId.
// Phase 2: second prompt to the same stdin → wait for _devdy_permission_request
//   → assert threadId still matches → deny → finish.
function runPhases1And2() {
  return new Promise((resolve, reject) => {
    const work = mkdtempSync(join(tmpdir(), 'devdy-codex-ae-'))
    const childEnv = { ...codexEnv(), ...process.env }
    delete childEnv.DEVDY_RESUME_SESSION
    const child = spawn('node', [join(here, 'index.mjs')], {
      cwd: work,
      stdio: ['pipe', 'pipe', 'pipe'],
      env: { ...childEnv, DEVDY_PERMISSION_MODE: 'acceptEdits' },
    })
    let buf = ''
    let threadId = null
    // 'p1-wait' → 'p1-turn-done' → 'p2-wait' → 'done'
    let state = 'p1-wait'
    const p1 = { sawPermission: false, threadId: null }
    const p2 = { sawPermission: false, threadId: null }
    let finished = false

    const finish = (err) => {
      if (finished) return
      finished = true
      try { child.kill() } catch {}
      if (err) reject(err)
      else resolve({ p1, p2, threadId })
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
        if (m.type === '_devdy_error') console.error('[error]', m.error)

        if (state === 'p1-wait') {
          if (m.type === '_devdy_permission_request') {
            p1.sawPermission = true
            p1.threadId = threadId
            child.stdin.write(JSON.stringify({ type: 'permission_response', requestId: m.requestId, decision: 'deny' }) + '\n')
            state = 'p1-turn-done'
          }
        } else if (state === 'p1-turn-done') {
          // Wait for the turn to complete before sending the next prompt.
          if (m.type === 'result' || m.type === '_devdy_done') {
            state = 'p2-wait'
            child.stdin.write(JSON.stringify({ type: 'prompt', text: PROMPT }) + '\n')
          }
        } else if (state === 'p2-wait') {
          if (m.type === '_devdy_permission_request') {
            p2.sawPermission = true
            p2.threadId = threadId
            child.stdin.write(JSON.stringify({ type: 'permission_response', requestId: m.requestId, decision: 'deny' }) + '\n')
            state = 'done'
            // Give the deny response a moment to propagate before stopping.
            setTimeout(() => finish(), 300)
          }
        }
      }
    })
    child.stderr.on('data', (d) => process.stderr.write('[e]' + d))
    child.on('exit', () => { if (!finished) finish() })
    child.stdin.write(JSON.stringify({ type: 'prompt', text: PROMPT }) + '\n')
    setTimeout(() => finish(new Error(`phases 1+2 timed out after ${PHASE_TIMEOUT_MS * 2}ms`)), PHASE_TIMEOUT_MS * 2)
  })
}

// Phase 3: fresh sidecar resuming the same thread.
function runPhase3(resumeThreadId) {
  return new Promise((resolve, reject) => {
    const work = mkdtempSync(join(tmpdir(), 'devdy-codex-ae-'))
    const childEnv = { ...codexEnv(), ...process.env }
    const child = spawn('node', [join(here, 'index.mjs')], {
      cwd: work,
      stdio: ['pipe', 'pipe', 'pipe'],
      env: { ...childEnv, DEVDY_PERMISSION_MODE: 'acceptEdits', DEVDY_RESUME_SESSION: resumeThreadId },
    })
    let buf = '', threadId = null, sawPermission = false, finished = false
    const finish = (err) => {
      if (finished) return
      finished = true
      try { child.kill() } catch {}
      if (err) reject(err)
      else resolve({ sawPermission, threadId })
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
          setTimeout(() => finish(), 300)
        }
        if (m.type === '_devdy_error') { console.error('[error]', m.error); finish(new Error(m.error)) }
      }
    })
    child.stderr.on('data', (d) => process.stderr.write('[e]' + d))
    child.on('exit', () => { if (!finished) finish() })
    child.stdin.write(JSON.stringify({ type: 'prompt', text: PROMPT }) + '\n')
    setTimeout(() => finish(new Error(`phase 3 timed out after ${PHASE_TIMEOUT_MS}ms`)), PHASE_TIMEOUT_MS)
  })
}

console.log('phases 1+2: single process, two sequential turns')
const { p1, p2, threadId } = await runPhases1And2()
console.log('  p1 — threadId:', p1.threadId, '| gotPermission:', p1.sawPermission)
console.log('  p2 — threadId:', p2.threadId, '| gotPermission:', p2.sawPermission)
// Thread ID must be stable across both turns on the same process.
const sameThread = p1.threadId != null && p1.threadId === p2.threadId
console.log('  sameThread (p1===p2):', sameThread)

console.log('phase 3: fresh sidecar resuming thread', threadId)
const p3 = await runPhase3(threadId)
console.log('  threadId:', p3.threadId, '| gotPermission:', p3.sawPermission)
// Resumed session must arrive on the same thread.
const resumedCorrectThread = p3.threadId === threadId

const pass = p1.sawPermission && p2.sawPermission && p3.sawPermission && sameThread && resumedCorrectThread
console.log('\n──────── RESULT ────────')
console.log({ p1: p1.sawPermission, p2: p2.sawPermission, p3: p3.sawPermission, sameThread, resumedCorrectThread, pass })
console.log(`VERDICT: ${pass ? 'PASS ✅' : 'FAIL ❌'}`)
process.exit(pass ? 0 : 1)
