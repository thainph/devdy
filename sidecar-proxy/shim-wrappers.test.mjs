// Tests for the POSIX sh wrapper shims that delegate to DEVDY_NODE_BIN.
// Run with: node --test sidecar-proxy/shim-wrappers.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { mkdtempSync, writeFileSync, chmodSync, rmSync, existsSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'
import { tmpdir } from 'node:os'

const HERE = dirname(fileURLToPath(import.meta.url))

const WRAPPERS = ['gh', 'glab', 'aws', 'az', 'terraform', 'wrangler', 'ssh', 'scp', 'git-credential-devdy', 'devdy-git-hook', 'devdy-askpass']

// Verify sh syntax of every wrapper.
test('all wrappers pass /bin/sh -n syntax check', () => {
  for (const name of WRAPPERS) {
    const r = spawnSync('/bin/sh', ['-n', join(HERE, name)], { encoding: 'utf8' })
    assert.strictEqual(r.status, 0, `${name}: /bin/sh -n failed: ${r.stderr}`)
  }
})

// When DEVDY_NODE_BIN is set to the current node binary, the wrapper must
// successfully execute the companion .mjs file. We use devdy-askpass, which
// needs no broker and simply prints DEVDY_ASKPASS_PASS (or empty) then exits 0.
test('wrapper runs .mjs via DEVDY_NODE_BIN when set', () => {
  const wrapper = join(HERE, 'devdy-askpass')
  const r = spawnSync('/bin/sh', [wrapper], {
    env: { ...process.env, DEVDY_NODE_BIN: process.execPath, DEVDY_ASKPASS_PASS: 'sentinel' },
    encoding: 'utf8',
  })
  assert.strictEqual(r.status, 0, `expected exit 0, got ${r.status}; stderr: ${r.stderr}`)
  assert.strictEqual(r.stdout.trim(), 'sentinel', 'expected DEVDY_ASKPASS_PASS on stdout')
})

// When DEVDY_NODE_BIN is unset, every wrapper must exit non-zero (fail-closed)
// and print DEVDY_NODE_BIN in stderr.
test('wrapper exits non-zero when DEVDY_NODE_BIN is unset', () => {
  for (const name of WRAPPERS) {
    const env = { ...process.env }
    delete env.DEVDY_NODE_BIN
    const r = spawnSync('/bin/sh', [join(HERE, name)], { env, encoding: 'utf8' })
    assert.notStrictEqual(r.status, 0, `${name}: should fail when DEVDY_NODE_BIN is unset, but exited 0`)
    assert.match(r.stderr, /DEVDY_NODE_BIN/, `${name}: stderr should mention DEVDY_NODE_BIN`)
  }
})

// When DEVDY_NODE_BIN is unset, wrappers must NOT fall back to the `node` on PATH.
// We prepend a fake sentinel `node` that writes a marker file when invoked.
test('wrapper does not fall back to PATH node when DEVDY_NODE_BIN is unset', () => {
  const tmp = mkdtempSync(join(tmpdir(), 'devdy-proxy-test-'))
  try {
    const markerFile = join(tmp, 'fallback-used')
    const fakeNode = join(tmp, 'node')
    writeFileSync(fakeNode, `#!/bin/sh\ntouch "${markerFile}"\nexit 1\n`)
    chmodSync(fakeNode, 0o755)

    for (const name of WRAPPERS) {
      const env = { ...process.env, PATH: `${tmp}:${process.env.PATH}` }
      delete env.DEVDY_NODE_BIN
      spawnSync('/bin/sh', [join(HERE, name)], { env })
      assert.ok(!existsSync(markerFile), `${name}: fell back to PATH node — fail-closed violated`)
    }
  } finally {
    rmSync(tmp, { recursive: true, force: true })
  }
})
