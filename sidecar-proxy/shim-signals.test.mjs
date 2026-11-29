// Signal handling shared by the shims (shim.mjs forwardTermination /
// exitLikeChild): a group kill must reach the real binary once, a kill aimed at
// the shim alone is forwarded after a delay, and the shim dies by the child's
// signal. Run with: node --test sidecar-proxy/shim-signals.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'

const shimUrl = new URL('./shim.mjs', import.meta.url).href
// The "real binary": counts SIGTERMs, exits by the signal 300 ms after the first.
const CHILD = `
let n = 0
process.on('SIGTERM', () => {
  n += 1
  if (n === 1) setTimeout(() => { process.stderr.write('count=' + n + '\\n'); process.removeAllListeners('SIGTERM'); process.kill(process.pid, 'SIGTERM') }, 300)
})
process.stdout.write('ready\\n')
setInterval(() => {}, 1000)
`
// A minimal shim around it, using the shared helpers.
const shimScript = (forward) => `
import { spawn } from 'node:child_process'
import { forwardTermination, exitLikeChild } from ${JSON.stringify(shimUrl)}
const child = spawn(process.execPath, ['-e', ${JSON.stringify(CHILD)}], { stdio: 'inherit' })
forwardTermination(child, { forward: ${forward}, delayMs: 500 })
child.on('exit', (code, signal) => exitLikeChild(code, signal))
`

function startShim(forward) {
  const shim = spawn(process.execPath, ['--input-type=module', '-e', shimScript(forward)], {
    detached: true, // own process group, so the test can kill the whole group
    stdio: ['ignore', 'pipe', 'pipe'],
  })
  let stderr = ''
  shim.stderr.on('data', (d) => (stderr += d))
  const ready = new Promise((resolve) => shim.stdout.once('data', resolve))
  const exited = new Promise((resolve) => shim.on('exit', (code, signal) => resolve({ code, signal, stderr })))
  return { shim, ready, exited }
}

test('group kill: the child gets one SIGTERM (no forwarded second copy)', async () => {
  const { shim, ready, exited } = startShim(true)
  await ready
  process.kill(-shim.pid, 'SIGTERM')
  const r = await exited
  assert.match(r.stderr, /count=1/)
  assert.equal(r.signal, 'SIGTERM')
})

test('kill aimed at the shim alone is forwarded; shim dies by the same signal', async () => {
  const { shim, ready, exited } = startShim(true)
  await ready
  shim.kill('SIGTERM')
  const r = await exited
  assert.match(r.stderr, /count=1/)
  assert.equal(r.signal, 'SIGTERM')
})

test('terraform (forward: false): a group kill still reaches the child once', async () => {
  const { shim, ready, exited } = startShim(false)
  await ready
  process.kill(-shim.pid, 'SIGTERM')
  const r = await exited
  assert.match(r.stderr, /count=1/)
  assert.equal(r.signal, 'SIGTERM')
})

