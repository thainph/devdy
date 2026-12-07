// A finished turn keeps the sidecar (and its app-server thread) up: the next
// prompt on stdin runs as another turn of the same thread, each turn reports
// only its own usage, and the session ends cleanly once stdin closes.
import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'
import { mkdtempSync } from 'node:fs'
import { tmpdir } from 'node:os'

const here = dirname(fileURLToPath(import.meta.url))
const env = {
  ...process.env,
  DEVDY_PERMISSION_MODE: 'default',
  DEVDY_CODEX_PATH: join(here, 'test-fixture-app-server.mjs'),
  DEVDY_FIXTURE_SIMPLE_TURNS: '1',
}
delete env.DEVDY_RESUME_SESSION
const child = spawn('node', [join(here, 'index.mjs')], {
  cwd: mkdtempSync(join(tmpdir(), 'devdy-codex-multi-')),
  stdio: ['pipe', 'pipe', 'inherit'],
  env,
})
const timer = setTimeout(() => { child.kill('SIGKILL'); report('timeout') }, 20_000)

const msgs = []
const results = []
let buffer = ''
let closedBeforeEnd = false
let stdinEnded = false
const prompt = (text) => child.stdin.write(JSON.stringify({ type: 'prompt', text }) + '\n')

child.stdout.on('data', (chunk) => {
  buffer += chunk.toString()
  let nl
  while ((nl = buffer.indexOf('\n')) >= 0) {
    const line = buffer.slice(0, nl).trim()
    buffer = buffer.slice(nl + 1)
    if (!line) continue
    let m
    try { m = JSON.parse(line) } catch { continue }
    msgs.push(m)
    if (m.type === '_devdy_ready') prompt('first')
    if (m.type === '_devdy_closed' && !stdinEnded) closedBeforeEnd = true
    if (m.type === 'result') {
      results.push(m)
      if (results.length === 1) {
        // Idle between turns: the process must stay up.
        setTimeout(() => prompt('second'), 400)
      } else {
        setTimeout(() => { stdinEnded = true; child.stdin.end() }, 200)
      }
    }
  }
})
child.on('close', (code) => { clearTimeout(timer); report(code) })

function report(exitCode) {
  const replies = msgs
    .filter((m) => m.type === 'assistant')
    .map((m) => m.message?.content?.[0]?.text)
  const inits = msgs.filter((m) => m.type === 'system' && m.subtype === 'init')
  const closed = msgs.find((m) => m.type === '_devdy_closed')
  const checks = {
    twoTurns: results.length === 2,
    bothReplies: replies.includes('reply 1') && replies.includes('reply 2'),
    oneThread: inits.length === 1,
    stayedUp: !closedBeforeEnd,
    firstUsage: results[0]?.usage?.output_tokens === 5,
    secondTurnNoStaleUsage: results[1]?.usage === undefined,
    cleanClose: closed?.code === 0 && closed?.signal === null,
    exitCode: exitCode === 0,
  }
  const pass = Object.values(checks).every(Boolean)
  console.log(JSON.stringify({ checks, pass }))
  process.exit(pass ? 0 : 1)
}
