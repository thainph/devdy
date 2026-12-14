/**
 * Resource completeness check for Tauri sidecar bundles.
 *
 * For every file explicitly listed in src-tauri/tauri.conf.json "resources",
 * recursively follows all relative static/dynamic imports and asserts each
 * reachable file is also covered by the resources map (either as an individual
 * entry or under a whole-directory entry such as "sidecar-mcp/lib").
 *
 * Run with: node --test scripts/check-sidecar-resources.test.mjs
 *
 * Design notes:
 * - Skips files that do not yet exist on disk (e.g. a file added by a
 *   different branch) so the test does not fail during integration; once the
 *   file lands it will be asserted.
 * - Handles `await import('./x.mjs')` because `import(` appears regardless of
 *   the preceding `await`.
 */

import { readFileSync, existsSync, readdirSync, statSync } from 'node:fs'
import { resolve, join, dirname, relative } from 'node:path'
import { fileURLToPath } from 'node:url'
import { test } from 'node:test'
import assert from 'node:assert/strict'

const HERE = dirname(fileURLToPath(import.meta.url))
const ROOT = join(HERE, '..')
const TAURI_CONF = join(ROOT, 'src-tauri', 'tauri.conf.json')

// ----- Load tauri.conf.json resource entries --------------------------------

const conf = JSON.parse(readFileSync(TAURI_CONF, 'utf8'))
const rawResources = conf.bundle.resources // { "../rel/key": "bundle/path", ... }

// Resolve each key to an absolute path; note whether it names a directory.
const resourceEntries = Object.entries(rawResources).map(([key]) => {
  const abs = resolve(ROOT, 'src-tauri', key)
  const isDir = existsSync(abs) && statSync(abs).isDirectory()
  return { abs, isDir }
})

/** True iff absPath is covered by some entry in the resources map. */
function isCovered(absPath) {
  for (const { abs, isDir } of resourceEntries) {
    if (isDir
      ? (absPath === abs || absPath.startsWith(abs + '/'))
      : absPath === abs) {
      return true
    }
  }
  return false
}

// ----- Import scanner -------------------------------------------------------

// Static: `import ... from './x'` and bare `import './x'`
// Non-greedy [^'"(;]+? so it doesn't swallow the `from` keyword.
const STATIC_RE = /\bimport\s+(?:[^'"(;]+?\s+from\s+)?['"](\.[^'"]+)['"]/g

// Dynamic: `import('./x')` — also matches `await import('./x')`
const DYNAMIC_RE = /\bimport\s*\(\s*['"](\.[^'"]+)['"]\s*\)/g

function collectRelativeImports(absFile) {
  if (!existsSync(absFile)) return []
  const src = readFileSync(absFile, 'utf8')
  const specs = new Set()
  for (const re of [STATIC_RE, DYNAMIC_RE]) {
    re.lastIndex = 0
    let m
    while ((m = re.exec(src)) !== null) {
      const spec = m[1]
      if (spec.startsWith('./') || spec.startsWith('../')) specs.add(spec)
    }
  }
  return [...specs]
}

function resolveSpec(baseFile, spec) {
  let p = resolve(dirname(baseFile), spec)
  // Specifier with no extension: try appending .mjs (Node sidecar convention).
  if (!existsSync(p) && existsSync(p + '.mjs')) p += '.mjs'
  return p
}

/**
 * Returns the set of all files transitively reachable from entryAbs via
 * relative imports, not including the entry point itself.
 */
function transitiveImports(entryAbs) {
  const visited = new Set([entryAbs])
  const queue = [entryAbs]
  while (queue.length) {
    const current = queue.shift()
    for (const spec of collectRelativeImports(current)) {
      const resolved = resolveSpec(current, spec)
      if (!visited.has(resolved)) {
        visited.add(resolved)
        queue.push(resolved)
      }
    }
  }
  visited.delete(entryAbs)
  return visited
}

// ----- Tests: one per explicitly-listed resource file -----------------------

const explicitFiles = resourceEntries
  .filter(({ isDir, abs }) => !isDir && existsSync(abs))
  .map(({ abs }) => abs)

for (const entry of explicitFiles) {
  const label = relative(ROOT, entry)
  test(`${label}: all transitive imports are bundled`, () => {
    const reached = transitiveImports(entry)
    const missing = [...reached]
      // Only assert on files that exist on disk; absent files belong to a
      // future branch and will be checked once they land.
      .filter(p => existsSync(p) && !isCovered(p))
      .map(p => relative(ROOT, p))
      .sort()
    assert.deepStrictEqual(
      missing,
      [],
      `Reached from ${label} but not in tauri.conf.json resources:\n  ${missing.join('\n  ')}`,
    )
  })
}

// Native platform packages ship a ~220 MB binary; the Engine Manager downloads
// it at runtime instead, so the bundle must never contain one.
test('sidecar: no claude-agent-sdk native packages in bundle', () => {
  const sdkScope = join(ROOT, 'sidecar', 'node_modules', '@anthropic-ai')
  if (!existsSync(sdkScope)) return // deps not installed — skip
  const natives = readdirSync(sdkScope).filter(e => e.startsWith('claude-agent-sdk-'))
  assert.deepStrictEqual(
    natives,
    [],
    `Native SDK packages must be pruned before bundling:\n  ${natives.join('\n  ')}`,
  )
})
