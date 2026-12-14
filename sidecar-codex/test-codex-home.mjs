// CODEX_HOME is forwarded to the app-server child process, and the keychain
// rules file is written inside CODEX_HOME/rules/ (not ~/.codex/rules/).
import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'
import { existsSync, mkdtempSync, readFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import assert from 'node:assert/strict'

const here = dirname(fileURLToPath(import.meta.url))
const codexHome = mkdtempSync(join(tmpdir(), 'devdy-codex-home-test-'))
const fixtureLog = join(codexHome, 'fixture.log')

const childEnv = { ...process.env }
delete childEnv.DEVDY_RESUME_SESSION

await new Promise((resolve, reject) => {
  const child = spawn('node', [join(here, 'index.mjs')], {
    cwd: mkdtempSync(join(tmpdir(), 'devdy-codex-home-cwd-')),
    stdio: ['pipe', 'pipe', 'pipe'],
    env: {
      ...childEnv,
      DEVDY_CODEX_PATH: join(here, 'test-fixture-app-server.mjs'),
      DEVDY_FIXTURE_LOG: fixtureLog,
      CODEX_HOME: codexHome,
    },
  })
  const timer = setTimeout(() => { child.kill('SIGKILL'); reject(new Error('timeout')) }, 10_000)
  let buf = ''
  child.stdout.on('data', (chunk) => {
    buf += chunk.toString()
    if (buf.includes('"_devdy_ready"')) child.stdin.end()
  })
  child.on('exit', () => { clearTimeout(timer); resolve() })
})

// Rules file must be in CODEX_HOME/rules/, not ~/.codex/rules/
const rulesFile = join(codexHome, 'rules', 'devdy-keychain.rules')
assert.ok(existsSync(rulesFile), `keychain rules not found at ${rulesFile}`)
assert.match(readFileSync(rulesFile, 'utf8'), /prefix_rule\(/)
console.log('ok   keychain rules written to CODEX_HOME/rules/')

// Fixture must have received CODEX_HOME in its environment
const logLines = readFileSync(fixtureLog, 'utf8').trim().split('\n').map((l) => JSON.parse(l))
const startEntry = logLines.find((e) => e.argv !== undefined)
assert.ok(startEntry, 'fixture log must have an argv entry')
assert.equal(startEntry.codexHome, codexHome, `fixture saw CODEX_HOME=${startEntry.codexHome}, expected ${codexHome}`)
console.log('ok   CODEX_HOME forwarded to app-server child process')

console.log('\nall 2 passed')
