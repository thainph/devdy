#!/usr/bin/env node
// Maintains src-tauri/engines.json, the pinned claude / codex / node versions
// the Engine Manager downloads (.workspace/docs/03-design/engine-manager.md).
//
//   node scripts/engines-manifest.mjs update [--claude <sdkVersion> | --claude-from-sdk]
//                                            [--codex <version>] [--node <version|major>]
//       Fetches hashes from the npm registry / nodejs.org, checks them
//       (npm registry signatures + provenance subject, node SHASUMS256 GPG
//       signature when gpg is available) and rewrites the manifest for review.
//
//   node scripts/engines-manifest.mjs verify
//       Offline. Checks the manifest format and that claude.version matches the
//       claudeCodeVersion of the SDK installed in sidecar/node_modules (skipped
//       with a notice when the sidecar deps are not installed). Exit 1 on error.
//
// The format rules mirror src-tauri/src/engines/manifest.rs; keep them in sync.
import { execFileSync } from 'node:child_process'
import { createVerify } from 'node:crypto'
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

const repoRoot = join(dirname(fileURLToPath(import.meta.url)), '..')
export const DEFAULT_MANIFEST = join(repoRoot, 'src-tauri', 'engines.json')
export const DEFAULT_SDK_DIR = join(repoRoot, 'sidecar', 'node_modules', '@anthropic-ai', 'claude-agent-sdk')

export const PLATFORM = 'darwin-arm64'
export const ENGINES = ['claude', 'codex', 'node']
const SPEC_KEYS = ['version', 'npm', 'integrity', 'url', 'sha256', 'root', 'bin', 'extraPath', 'teamId']
const CLAUDE_PLATFORM_PKG = '@anthropic-ai/claude-agent-sdk-darwin-arm64'
const CODEX_PKG = '@openai/codex'
const REGISTRY = 'https://registry.npmjs.org'

// ------------------------------------------------------------- validation --

const isVersion = (v) => typeof v === 'string' && /^\d+\.\d+\.\d+$/.test(v)

/** `@scope/name@1.2.3-tag` → { name, version } or null. */
export function splitNpmSpec(spec) {
  if (typeof spec !== 'string') return null
  const at = spec.lastIndexOf('@')
  if (at <= 0) return null
  const name = spec.slice(0, at)
  const version = spec.slice(at + 1)
  if (!/^@?[A-Za-z0-9\-._/]+$/.test(name) || !/^\d[A-Za-z0-9\-.+]*$/.test(version)) return null
  return { name, version }
}

function integrityOk(s) {
  if (typeof s !== 'string' || !s.startsWith('sha512-')) return false
  const b64 = s.slice(7)
  if (!/^[A-Za-z0-9+/]+={0,2}$/.test(b64)) return false
  return Buffer.from(b64, 'base64').length === 64
}

function relPathError(p) {
  if (typeof p !== 'string' || p === '') return 'empty path'
  if (p.includes('\\') || p.endsWith('/')) return `"${p}" must use '/' and no trailing slash`
  if (p.startsWith('/') || p.split('/').some((c) => c === '' || c === '.' || c === '..'))
    return `"${p}" must be relative without '.' or '..'`
  return null
}

const underRoot = (root, p) => !root || p.startsWith(`${root}/`)

/**
 * Validate a parsed manifest. Returns a list of error strings (empty = valid).
 * Besides the format rules shared with Rust, checks per-engine consistency
 * (codex npm tag carries its version, node url/root/bin name its version).
 */
export function validateManifest(m) {
  const errors = []
  if (!m || typeof m !== 'object' || Array.isArray(m)) return ['manifest must be a JSON object']
  for (const k of Object.keys(m)) {
    if (k !== 'platform' && !ENGINES.includes(k)) errors.push(`unknown top-level key "${k}"`)
  }
  if (m.platform !== PLATFORM) errors.push(`platform must be "${PLATFORM}"`)

  for (const engine of ENGINES) {
    const s = m[engine]
    const err = (msg) => errors.push(`${engine}: ${msg}`)
    if (!s || typeof s !== 'object') {
      err('missing')
      continue
    }
    for (const k of Object.keys(s)) if (!SPEC_KEYS.includes(k)) err(`unknown key "${k}"`)
    if (!isVersion(s.version)) err(`version "${s.version}" is not MAJOR.MINOR.PATCH`)

    const hasNpm = s.npm !== undefined || s.integrity !== undefined
    const hasUrl = s.url !== undefined || s.sha256 !== undefined
    if (hasNpm === hasUrl) {
      err('exactly one source is required: npm+integrity or url+sha256')
    } else if (hasNpm) {
      if (!splitNpmSpec(s.npm)) err(`npm "${s.npm}" is not <name>@<version>`)
      if (!integrityOk(s.integrity)) err('integrity must be sha512-<base64 of 64 bytes>')
    } else {
      if (typeof s.url !== 'string' || !s.url.startsWith('https://')) err('url must be https')
      if (typeof s.sha256 !== 'string' || !/^[0-9a-f]{64}$/.test(s.sha256))
        err('sha256 must be 64 lowercase hex chars')
    }

    const root = s.root ?? ''
    if (root !== '') {
      const e = relPathError(root)
      if (e) err(`root: ${e}`)
    }
    const binErr = relPathError(s.bin)
    if (binErr) err(`bin: ${binErr}`)
    else if (!underRoot(root, s.bin)) err(`bin: "${s.bin}" is not under root "${root}"`)
    if (s.extraPath !== undefined && !Array.isArray(s.extraPath)) err('extraPath must be an array')
    for (const p of s.extraPath ?? []) {
      const e = relPathError(p)
      if (e) err(`extraPath: ${e}`)
      else if (!underRoot(root, p) && p !== root) err(`extraPath: "${p}" is not under root "${root}"`)
    }

    if (s.teamId === undefined || s.teamId === null) {
      if (engine !== 'node') err('teamId is required')
    } else if (typeof s.teamId !== 'string' || !/^[A-Z0-9]{10}$/.test(s.teamId)) {
      err(`teamId "${s.teamId}" must be 10 uppercase alphanumerics`)
    }

    // Per-engine consistency.
    const npm = splitNpmSpec(s.npm)
    if (engine === 'claude' && npm && npm.name !== CLAUDE_PLATFORM_PKG)
      err(`npm package must be ${CLAUDE_PLATFORM_PKG}`)
    if (engine === 'codex' && npm) {
      if (npm.name !== CODEX_PKG) err(`npm package must be ${CODEX_PKG}`)
      if (npm.version !== `${s.version}-${PLATFORM}`) err(`npm version must be ${s.version}-${PLATFORM}`)
    }
    if (engine === 'node' && isVersion(s.version)) {
      const dir = `node-v${s.version}-${PLATFORM}`
      if (s.url !== `https://nodejs.org/dist/v${s.version}/${dir}.tar.gz`) err(`url must point at v${s.version} ${dir}.tar.gz`)
      if (root !== dir) err(`root must be "${dir}"`)
      if (s.bin !== `${dir}/bin/node`) err(`bin must be "${dir}/bin/node"`)
    }
  }
  return errors
}

/**
 * Compare the manifest's claude pin with an installed SDK package.json.
 * Returns { skipped: true } when the SDK is not installed, else { errors }.
 */
export function checkAgainstSdk(m, sdkDir) {
  const pkgPath = join(sdkDir, 'package.json')
  if (!existsSync(pkgPath)) return { skipped: true, errors: [] }
  const pkg = JSON.parse(readFileSync(pkgPath, 'utf8'))
  const errors = []
  if (pkg.claudeCodeVersion !== m.claude?.version)
    errors.push(
      `claude.version ${m.claude?.version} != claudeCodeVersion ${pkg.claudeCodeVersion} of installed SDK ${pkg.version}`,
    )
  const npm = splitNpmSpec(m.claude?.npm)
  if (npm && npm.version !== pkg.version)
    errors.push(`claude.npm version ${npm.version} != installed SDK version ${pkg.version}`)
  return { skipped: false, errors, sdkVersion: pkg.version }
}

/** Serialize with a stable key order so `update` produces minimal diffs. */
export function formatManifest(m) {
  const out = { platform: m.platform }
  for (const engine of ENGINES) {
    const s = {}
    for (const k of SPEC_KEYS) if (m[engine]?.[k] !== undefined) s[k] = m[engine][k]
    out[engine] = s
  }
  return `${JSON.stringify(out, null, 2)}\n`
}

export function parseArgs(argv) {
  const [cmd, ...rest] = argv
  const opts = { cmd, manifest: DEFAULT_MANIFEST, sdkDir: DEFAULT_SDK_DIR }
  for (let i = 0; i < rest.length; i++) {
    const a = rest[i]
    const val = () => {
      const v = rest[++i]
      if (v === undefined || v.startsWith('--')) throw new Error(`${a} needs a value`)
      return v
    }
    if (a === '--claude') opts.claude = val()
    else if (a === '--claude-from-sdk') opts.claudeFromSdk = true
    else if (a === '--codex') opts.codex = val()
    else if (a === '--node') opts.node = val()
    else if (a === '--manifest') opts.manifest = val()
    else if (a === '--sdk-dir') opts.sdkDir = val()
    else throw new Error(`unknown argument ${a}`)
  }
  if (opts.claude && opts.claudeFromSdk) throw new Error('use either --claude or --claude-from-sdk')
  return opts
}

// ------------------------------------------------------------------ verify --

export function verify(opts) {
  let m
  try {
    m = JSON.parse(readFileSync(opts.manifest, 'utf8'))
  } catch (e) {
    return { ok: false, lines: [`cannot read ${opts.manifest}: ${e.message}`] }
  }
  const lines = validateManifest(m)
  const sdk = checkAgainstSdk(m, opts.sdkDir)
  if (sdk.skipped) {
    console.log('[engines-manifest] SDK not installed in sidecar/node_modules: skipping claudeCodeVersion check')
  }
  lines.push(...sdk.errors)
  return { ok: lines.length === 0, lines }
}

// ------------------------------------------------------------------ update --

async function getJson(url) {
  const res = await fetch(url)
  if (!res.ok) throw new Error(`GET ${url}: HTTP ${res.status}`)
  return res.json()
}

async function getText(url) {
  const res = await fetch(url)
  if (!res.ok) throw new Error(`GET ${url}: HTTP ${res.status}`)
  return res.text()
}

let registryKeys
/** Verify npm registry ECDSA signatures over `<name>@<version>:<integrity>`. */
async function verifyRegistrySignature(name, version, dist) {
  registryKeys ??= (await getJson(`${REGISTRY}/-/npm/v1/keys`)).keys
  const msg = `${name}@${version}:${dist.integrity}`
  for (const sig of dist.signatures ?? []) {
    const key = registryKeys.find((k) => k.keyid === sig.keyid)
    if (!key || (key.expires && new Date(key.expires) < new Date())) continue
    const v = createVerify('SHA256')
    v.update(msg)
    if (v.verify({ key: Buffer.from(key.key, 'base64'), format: 'der', type: 'spki' }, Buffer.from(sig.sig, 'base64')))
      return
  }
  throw new Error(`${name}@${version}: no valid npm registry signature`)
}

/**
 * When the package publishes provenance, check that an attestation's subject
 * digest equals the registry integrity. (Full sigstore verification is what
 * `npm audit signatures` does on an installed tree; this catches a mismatched
 * tarball without downloading it.)
 */
async function checkProvenance(name, version, dist) {
  if (!dist.attestations?.url) return 'none published'
  const body = await getJson(dist.attestations.url)
  const want = Buffer.from(dist.integrity.slice(7), 'base64').toString('hex')
  for (const a of body.attestations ?? []) {
    const payload = a.bundle?.dsseEnvelope?.payload
    if (!payload) continue
    const stmt = JSON.parse(Buffer.from(payload, 'base64').toString('utf8'))
    if ((stmt.subject ?? []).some((s) => s.digest?.sha512 === want)) return `ok (${a.predicateType})`
  }
  throw new Error(`${name}@${version}: provenance attestation does not match integrity`)
}

async function npmPin(name, version) {
  const meta = await getJson(`${REGISTRY}/${name.replace('/', '%2f')}/${version}`)
  const dist = meta.dist
  if (!integrityOk(dist?.integrity)) throw new Error(`${name}@${version}: registry has no sha512 integrity`)
  await verifyRegistrySignature(name, version, dist)
  const prov = await checkProvenance(name, version, dist)
  console.log(`[engines-manifest] ${name}@${version}: registry signature ok, provenance ${prov}`)
  return { npm: `${name}@${version}`, integrity: dist.integrity, meta }
}

function hasGpg() {
  try {
    execFileSync('gpg', ['--version'], { stdio: 'ignore' })
    return true
  } catch {
    return false
  }
}

async function nodePin(want) {
  let version = want.replace(/^v/, '')
  if (/^\d+$/.test(version)) {
    const index = await getJson('https://nodejs.org/dist/index.json')
    const hit = index.find((r) => r.version.startsWith(`v${version}.`) && r.files.includes('osx-arm64-tar'))
    if (!hit) throw new Error(`no Node ${version}.x release for ${PLATFORM}`)
    version = hit.version.slice(1)
  }
  if (!isVersion(version)) throw new Error(`bad node version ${want}`)
  const base = `https://nodejs.org/dist/v${version}`
  const dir = `node-v${version}-${PLATFORM}`
  const sums = await getText(`${base}/SHASUMS256.txt`)
  const line = sums.split('\n').find((l) => l.trim().endsWith(`  ${dir}.tar.gz`))
  if (!line) throw new Error(`${dir}.tar.gz not in SHASUMS256.txt`)
  const sha256 = line.split(/\s+/)[0]

  if (hasGpg()) {
    const tmp = mkdtempSync(join(tmpdir(), 'engines-node-'))
    try {
      writeFileSync(join(tmp, 'SHASUMS256.txt'), sums)
      const sig = Buffer.from(await (await fetch(`${base}/SHASUMS256.txt.sig`)).arrayBuffer())
      writeFileSync(join(tmp, 'SHASUMS256.txt.sig'), sig)
      execFileSync('gpg', ['--verify', join(tmp, 'SHASUMS256.txt.sig'), join(tmp, 'SHASUMS256.txt')], {
        stdio: 'inherit',
      })
      console.log('[engines-manifest] node SHASUMS256.txt: GPG signature ok')
    } catch (e) {
      throw new Error(
        `node SHASUMS256.txt GPG verification failed (import the release keys from github.com/nodejs/release-keys): ${e.message}`,
      )
    } finally {
      rmSync(tmp, { recursive: true, force: true })
    }
  } else {
    console.warn('[engines-manifest] WARNING: gpg not found; node SHASUMS256.txt signature NOT verified')
  }
  return { version, url: `${base}/${dir}.tar.gz`, sha256, root: dir, bin: `${dir}/bin/node` }
}

async function update(opts) {
  const m = JSON.parse(readFileSync(opts.manifest, 'utf8'))

  let sdkVersion = opts.claude
  if (opts.claudeFromSdk) {
    const pkgPath = join(opts.sdkDir, 'package.json')
    if (!existsSync(pkgPath)) throw new Error(`--claude-from-sdk: ${pkgPath} not found (npm --prefix sidecar install)`)
    sdkVersion = JSON.parse(readFileSync(pkgPath, 'utf8')).version
  }
  if (sdkVersion) {
    const sdk = await getJson(`${REGISTRY}/@anthropic-ai%2fclaude-agent-sdk/${sdkVersion}`)
    if (!isVersion(sdk.claudeCodeVersion)) throw new Error(`SDK ${sdkVersion} has no claudeCodeVersion`)
    const pin = await npmPin(CLAUDE_PLATFORM_PKG, sdkVersion)
    Object.assign(m.claude, { version: sdk.claudeCodeVersion, npm: pin.npm, integrity: pin.integrity })
  }
  if (opts.codex) {
    const pin = await npmPin(CODEX_PKG, `${opts.codex}-${PLATFORM}`)
    Object.assign(m.codex, { version: opts.codex, npm: pin.npm, integrity: pin.integrity })
    // root/bin/extraPath are kept: re-check them against the tarball when the
    // codex package layout (codex-package.json) changes.
  }
  if (opts.node) Object.assign(m.node, await nodePin(opts.node))

  const errors = validateManifest(m)
  if (errors.length) throw new Error(`updated manifest is invalid:\n  ${errors.join('\n  ')}`)
  writeFileSync(opts.manifest, formatManifest(m))
  console.log(`[engines-manifest] wrote ${opts.manifest}`)
  console.log('[engines-manifest] teamId values are not re-derived: confirm with codesign -dv on the new binaries')
}

// -------------------------------------------------------------------- main --

async function main() {
  let opts
  try {
    opts = parseArgs(process.argv.slice(2))
  } catch (e) {
    console.error(`[engines-manifest] ${e.message}`)
    process.exit(2)
  }
  if (opts.cmd === 'verify') {
    const { ok, lines } = verify(opts)
    for (const l of lines) console.error(`[engines-manifest] ${l}`)
    if (!ok) process.exit(1)
    console.log('[engines-manifest] manifest OK')
  } else if (opts.cmd === 'update') {
    try {
      await update(opts)
    } catch (e) {
      console.error(`[engines-manifest] ${e.message}`)
      process.exit(1)
    }
  } else {
    console.error('usage: engines-manifest.mjs update [--claude <sdkVersion>|--claude-from-sdk] [--codex <v>] [--node <v|major>]')
    console.error('       engines-manifest.mjs verify')
    process.exit(2)
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) await main()
