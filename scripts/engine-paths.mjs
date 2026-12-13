/**
 * Resolve managed engine binary paths from src-tauri/engines.json.
 *
 * Usage in a test script:
 *   import { claudeEnv, codexEnv } from '../scripts/engine-paths.mjs'
 *   // Set env vars only if not already overridden:
 *   const env = { ...claudeEnv(), ...process.env }
 *
 * Each helper returns an object with the env vars the sidecar expects, or
 * throws with a clear message if the binary is not installed yet.
 */
import { existsSync, readFileSync } from 'node:fs'
import { homedir } from 'node:os'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'

const here = dirname(fileURLToPath(import.meta.url))
const ENGINES_JSON = join(here, '..', 'src-tauri', 'engines.json')

function loadManifest() {
  return JSON.parse(readFileSync(ENGINES_JSON, 'utf8'))
}

/** Strip a path prefix (`root + '/'`) from `full`, matching Rust's `EngineSpec::strip_root`. */
function stripRoot(root, full) {
  const prefix = root ? root + '/' : ''
  return prefix && full.startsWith(prefix) ? full.slice(prefix.length) : full
}

function engineBinPath(enginesRoot, name, spec) {
  const versionDir = join(enginesRoot, name, spec.version)
  const binRel = stripRoot(spec.root ?? '', spec.bin)
  return join(versionDir, binRel)
}

function enginesRoot() {
  return join(homedir(), '.devdy', 'engines')
}

/**
 * Env vars for the Claude sidecar: `{ DEVDY_CLAUDE_PATH }`.
 * Throws if the managed binary is not installed.
 */
export function claudeEnv() {
  if (process.env.DEVDY_CLAUDE_PATH) return {}
  const spec = loadManifest().claude
  const bin = engineBinPath(enginesRoot(), 'claude', spec)
  if (!existsSync(bin)) {
    throw new Error(
      `Managed claude ${spec.version} not found at ${bin}.\n` +
        'Install it via Devdy Settings → Engines, or set DEVDY_CLAUDE_PATH.',
    )
  }
  return { DEVDY_CLAUDE_PATH: bin }
}

/**
 * Env vars for the Codex sidecar: `{ DEVDY_CODEX_PATH, DEVDY_CODEX_EXTRA_PATH }`.
 * Throws if the managed binary is not installed.
 */
export function codexEnv() {
  if (process.env.DEVDY_CODEX_PATH) return {}
  const spec = loadManifest().codex
  const root = enginesRoot()
  const versionDir = join(root, 'codex', spec.version)
  const binRel = stripRoot(spec.root ?? '', spec.bin)
  const bin = join(versionDir, binRel)
  if (!existsSync(bin)) {
    throw new Error(
      `Managed codex ${spec.version} not found at ${bin}.\n` +
        'Install it via Devdy Settings → Engines, or set DEVDY_CODEX_PATH.',
    )
  }
  const extraDirs = (spec.extraPath ?? []).map((p) => join(versionDir, stripRoot(spec.root ?? '', p)))
  const result = { DEVDY_CODEX_PATH: bin }
  if (extraDirs.length) result.DEVDY_CODEX_EXTRA_PATH = extraDirs.join(':')
  return result
}
