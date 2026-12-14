// Offline tests for scripts/engines-manifest.mjs (parse / validate / verify).
// Run with: node --test scripts/engines-manifest.test.mjs
import assert from 'node:assert/strict'
import { execFileSync, spawnSync } from 'node:child_process'
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'

import {
  DEFAULT_MANIFEST,
  checkAgainstSdk,
  formatManifest,
  parseArgs,
  splitNpmSpec,
  validateManifest,
  verify,
} from './engines-manifest.mjs'

const script = join(dirname(fileURLToPath(import.meta.url)), 'engines-manifest.mjs')
const real = () => JSON.parse(readFileSync(DEFAULT_MANIFEST, 'utf8'))

function tmp() {
  return mkdtempSync(join(tmpdir(), 'engines-manifest-test-'))
}

function fakeSdk(dir, version, claudeCodeVersion) {
  mkdirSync(dir, { recursive: true })
  writeFileSync(join(dir, 'package.json'), JSON.stringify({ version, claudeCodeVersion }))
  return dir
}

test('the committed manifest is valid and formatted canonically', () => {
  const m = real()
  assert.deepEqual(validateManifest(m), [])
  assert.equal(readFileSync(DEFAULT_MANIFEST, 'utf8'), formatManifest(m))
})

test('rejects malformed fields', () => {
  const cases = [
    (m) => (m.platform = 'darwin-x64'),
    (m) => (m.claude.version = '2.1'),
    (m) => delete m.claude.integrity,
    (m) => (m.claude.integrity = 'sha512-AAAA'),
    (m) => (m.claude.url = 'https://x/y.tgz'),
    (m) => (m.claude.npm = 'nope'),
    (m) => (m.claude.npm = '@other/pkg@0.3.346'),
    (m) => (m.claude.bin = '/abs/claude'),
    (m) => (m.claude.bin = 'package/../claude'),
    (m) => (m.claude.bin = 'elsewhere/claude'),
    (m) => (m.claude.teamId = null),
    (m) => (m.claude.teamId = 'q6l2sf6ydw'),
    (m) => (m.claude.extra = 1),
    (m) => (m.codex.extraPath = ['../rg']),
    (m) => (m.codex.npm = '@openai/codex@0.1.0-darwin-arm64'),
    (m) => (m.node.sha256 = m.node.sha256.toUpperCase()),
    (m) => (m.node.url = m.node.url.replace('https', 'http')),
    (m) => (m.node.version = '26.0.0'),
    (m) => (m.gemini = {}),
  ]
  for (const mutate of cases) {
    const m = real()
    mutate(m)
    assert.notDeepEqual(validateManifest(m), [], `should reject: ${mutate}`)
  }
})

test('node teamId may be null', () => {
  const m = real()
  m.node.teamId = null
  assert.deepEqual(validateManifest(m), [])
})

test('splitNpmSpec', () => {
  assert.deepEqual(splitNpmSpec('@a/b@1.2.3-x'), { name: '@a/b', version: '1.2.3-x' })
  assert.equal(splitNpmSpec('@a/b'), null)
  assert.equal(splitNpmSpec('b@latest'), null)
})

test('SDK check: skip, match, mismatch', () => {
  const m = real()
  const dir = tmp()
  assert.equal(checkAgainstSdk(m, join(dir, 'missing')).skipped, true)

  const sdkVersion = splitNpmSpec(m.claude.npm).version
  const ok = fakeSdk(join(dir, 'ok'), sdkVersion, m.claude.version)
  assert.deepEqual(checkAgainstSdk(m, ok).errors, [])

  const old = fakeSdk(join(dir, 'old'), '0.3.288', '2.1.288')
  assert.equal(checkAgainstSdk(m, old).errors.length, 2)
})

test('parseArgs', () => {
  const o = parseArgs(['update', '--claude', '0.3.346', '--codex', '0.177.4', '--node', '26'])
  assert.equal(o.cmd, 'update')
  assert.equal(o.claude, '0.3.346')
  assert.equal(o.codex, '0.177.4')
  assert.equal(o.node, '26')
  assert.throws(() => parseArgs(['update', '--claude', '1', '--claude-from-sdk']))
  assert.throws(() => parseArgs(['update', '--codex']))
  assert.throws(() => parseArgs(['update', '--bogus']))
})

test('verify() reports format and SDK errors', () => {
  const dir = tmp()
  const manifest = join(dir, 'engines.json')
  const m = real()
  writeFileSync(manifest, formatManifest(m))
  assert.equal(verify({ manifest, sdkDir: join(dir, 'none') }).ok, true)

  const sdkDir = fakeSdk(join(dir, 'sdk'), '0.3.288', '2.1.288')
  assert.equal(verify({ manifest, sdkDir }).ok, false)

  m.codex.integrity = 'bad'
  writeFileSync(manifest, formatManifest(m))
  assert.equal(verify({ manifest, sdkDir: join(dir, 'none') }).ok, false)

  writeFileSync(manifest, '{')
  assert.equal(verify({ manifest, sdkDir: join(dir, 'none') }).ok, false)
})

test('CLI verify exit codes', () => {
  const dir = tmp()
  const manifest = join(dir, 'engines.json')
  writeFileSync(manifest, formatManifest(real()))
  execFileSync('node', [script, 'verify', '--manifest', manifest, '--sdk-dir', join(dir, 'none')])

  const bad = real()
  bad.platform = 'linux-x64'
  writeFileSync(manifest, formatManifest(bad))
  const r = spawnSync('node', [script, 'verify', '--manifest', manifest, '--sdk-dir', join(dir, 'none')])
  assert.equal(r.status, 1)
  assert.match(r.stderr.toString(), /platform/)

  assert.equal(spawnSync('node', [script, 'frobnicate']).status, 2)
})
