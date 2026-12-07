// Regression test: the sidecar must not lose stdout on exit.
//   - a ~2 MB reply followed at once by turn/completed must reach the broker
//     whole, plus `_devdy_closed`, even when the broker is slow to read (on
//     macOS the stdout pipe is async: a bare process.exit() dropped the tail);
//   - a multi-byte UTF-8 character split across two codex stdout chunks must
//     arrive intact (no U+FFFD).
import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'
import { mkdtempSync } from 'node:fs'
import { tmpdir } from 'node:os'

const here = dirname(fileURLToPath(import.meta.url))
const expected = 'é'.repeat(4) + 'x'.repeat(2 * 1024 * 1024) + ' Tiếng Việt ✓ 日本語'
const env = {
  ...process.env,
  DEVDY_PERMISSION_MODE: 'default',
  DEVDY_CODEX_PATH: join(here, 'test-fixture-app-server.mjs'),
  DEVDY_FIXTURE_BIG_TURN: '1',
}
delete env.DEVDY_RESUME_SESSION
const child = spawn('node', [join(here, 'index.mjs')], {
  cwd: mkdtempSync(join(tmpdir(), 'devdy-codex-flush-')),
  stdio: ['pipe', 'pipe', 'inherit'],
  env,
})
const timer = setTimeout(() => { child.kill('SIGKILL'); report('timeout') }, 20_000)

const chunks = []
let prompted = false
let stalled = false
let ended = false
child.stdout.on('data', (chunk) => {
  chunks.push(chunk)
  if (!prompted && Buffer.concat(chunks).includes('"_devdy_ready"')) {
    prompted = true
    child.stdin.write(JSON.stringify({ type: 'prompt', text: 'go' }) + '\n')
  }
  // The turn is over: end the session the way the broker does (it keeps a
  // finished turn's sidecar up until it closes stdin).
  if (!ended && Buffer.concat(chunks).includes('"type":"result"')) {
    ended = true
    child.stdin.end()
  }
  // Once the reply starts, stop reading for a while: a lagging broker.
  if (prompted && !stalled && Buffer.concat(chunks).includes('"assistant"')) {
    stalled = true
    child.stdout.pause()
    setTimeout(() => child.stdout.resume(), 1500)
  }
})
child.on('close', (code) => { clearTimeout(timer); report(code) })

function report(exitCode) {
  const msgs = []
  for (const line of Buffer.concat(chunks).toString('utf8').split('\n')) {
    if (!line.trim()) continue
    try { msgs.push(JSON.parse(line)) } catch { msgs.push({ type: 'UNPARSABLE' }) }
  }
  const text = msgs.find((m) => m.type === 'assistant')?.message?.content?.[0]?.text
  const closed = msgs.find((m) => m.type === '_devdy_closed')
  const checks = {
    fullReply: text === expected,
    noReplacementChar: typeof text === 'string' && !text.includes('�'),
    result: msgs.some((m) => m.type === 'result'),
    closed: closed?.code === 0 && closed?.signal === null,
    noGarbage: !msgs.some((m) => m.type === 'UNPARSABLE'),
    exitCode: exitCode === 0,
  }
  const pass = Object.values(checks).every(Boolean)
  console.log(JSON.stringify({ checks, textLength: text?.length, pass }))
  process.exit(pass ? 0 : 1)
}
