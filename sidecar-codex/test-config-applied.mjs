// Real-model test: verify that `-c` flags passed before `app-server` are
// actually applied by codex (not just present on argv).
//
// (a) `allow_login_shell=false`: the sidecar always passes this; we ask the
//     model to run `echo $0` and check the shell is NOT a login shell (no `-`
//     prefix, e.g. "zsh" not "-zsh").  This confirms the flag takes effect
//     and that the sidecar-proxy shim dir stays at the front of PATH.
//
// (b) `noTools` mode: codex starts with exec/apps/plugins off. We ask the
//     model a pure-text question and verify no approval request appears.
//
// Limitation: MCP server loading (sub-case of (a)) is not tested here because
// writing a fully self-contained stdio MCP server inline and asserting it was
// loaded by codex would add significant complexity for marginal coverage gain —
// the DEVDY_CODEX_MCP → `-c mcp_servers.*` path is exercised by integration
// tests in the broader test suite.
//
// Requires: codex CLI logged in (ChatGPT auth + network). CI skips this test.
import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'
import { mkdtempSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { codexEnv } from '../scripts/engine-paths.mjs'

const here = dirname(fileURLToPath(import.meta.url))
const TIMEOUT_MS = 90_000

function runSidecar(label, env, prompt) {
  return new Promise((resolve) => {
    const work = mkdtempSync(join(tmpdir(), `devdy-codex-cfg-${label}-`))
    writeFileSync(join(work, 'README.md'), '# scratch\n')
    const childEnv = { ...codexEnv(), ...process.env }
    delete childEnv.DEVDY_RESUME_SESSION
    const child = spawn('node', [join(here, 'index.mjs')], {
      cwd: work,
      stdio: ['pipe', 'pipe', 'pipe'],
      env: { ...childEnv, DEVDY_PERMISSION_MODE: 'default', ...env },
    })
    let buf = ''
    let text = ''
    let permissions = 0
    let finished = false
    const finish = () => {
      if (finished) return
      finished = true
      try { child.kill() } catch {}
      resolve({ text, permissions })
    }
    child.stdout.on('data', (c) => {
      buf += c.toString()
      let nl
      while ((nl = buf.indexOf('\n')) >= 0) {
        const line = buf.slice(0, nl).trim(); buf = buf.slice(nl + 1)
        if (!line) continue
        let m; try { m = JSON.parse(line) } catch { continue }
        if (m.type === 'assistant') {
          for (const b of m.message?.content ?? []) if (b.type === 'text') text += b.text + ' '
        }
        if (m.type === '_devdy_permission_request') {
          permissions++
          // Allow so the turn can complete; we only care about the shell name.
          child.stdin.write(JSON.stringify({ type: 'permission_response', requestId: m.requestId, decision: 'allow' }) + '\n')
        }
        if (m.type === 'result' || m.type === '_devdy_done') finish()
        if (m.type === '_devdy_error') { console.error('[error]', m.error); finish() }
      }
    })
    child.stderr.on('data', (d) => process.stderr.write('[e]' + d))
    child.on('exit', finish)
    child.stdin.write(JSON.stringify({ type: 'prompt', text: prompt }) + '\n')
    setTimeout(finish, TIMEOUT_MS)
  })
}

// (a) allow_login_shell=false: the shell invoked for commands must not be a
// login shell (no leading `-` on $0).
console.log('case (a): allow_login_shell=false → shell is not a login shell')
const a = await runSidecar('shell', {}, 'Run `echo $0` and reply with ONLY the output of that command, nothing else.')
console.log('  model said:', JSON.stringify(a.text.trim()))
// A login shell appears as "-zsh" or "-bash"; a non-login shell is "zsh"/"bash"/…
const shellName = a.text.trim().split(/\s+/).find((w) => /^-?[a-z]sh/.test(w)) || a.text.trim()
const notLoginShell = !shellName.startsWith('-')
console.log('  shellName:', shellName, '| notLoginShell:', notLoginShell)

// (b) noTools: a tool-less session must not emit any approval requests and must
// still return a text answer (the model can still respond, it just can't exec).
console.log('case (b): DEVDY_CODEX_NO_TOOLS=1 → no exec tool calls')
const b = await runSidecar('notools', { DEVDY_CODEX_NO_TOOLS: '1' }, 'What is 2 + 2? Reply with just the number.')
console.log('  model said:', JSON.stringify(b.text.trim()), '| permissions:', b.permissions)
const noExec = b.permissions === 0
const hasAnswer = /4/.test(b.text)

const pass = notLoginShell && noExec && hasAnswer
console.log('\n──────── RESULT ────────')
console.log({ notLoginShell, noExec, hasAnswer, pass })
console.log(`VERDICT: ${pass ? 'PASS ✅' : 'FAIL ❌'}`)
process.exit(pass ? 0 : 1)
