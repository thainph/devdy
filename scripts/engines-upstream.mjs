#!/usr/bin/env node
// scripts/engines-upstream.mjs
// Checks whether upstream claude / codex / node have newer versions and
// generates a compatibility report. Optionally applies the updates.
//
// Usage:
//   node scripts/engines-upstream.mjs [--engine claude|codex|node]
//                                     [--apply] [--report <file>]
//                                     [--summary <file>]   # JSON: { hasUpdate, current, latest }
//                                     [--artifact-dir <dir>]
//                                     [--manifest <path>]
import { execFileSync, spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { readdirSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

const __dir = dirname(fileURLToPath(import.meta.url))
const repoRoot = join(__dir, '..')
const DEFAULT_MANIFEST = join(repoRoot, 'src-tauri', 'engines.json')

const REGISTRY = 'https://registry.npmjs.org'
const SDK_PKG = '@anthropic-ai/claude-agent-sdk'
const CODEX_PKG = '@openai/codex'

// Devdy uses these SDK options / properties — flag any changelog mention.
export const DEVDY_CLAUDE_APIS = [
  'query', 'canUseTool', 'interrupt', 'settings', 'mcpServers', 'skills',
  'tools', 'permissionMode', 'resume', 'systemPrompt', 'pathToClaudeCodeExecutable',
  'includePartialMessages', 'disallowedTools', 'allowedTools', 'strictMcpConfig',
]

// Keywords to highlight in codex release notes
export const CODEX_KEYWORDS = [
  'app-server', 'approval', 'reviewer', 'config', '-c', 'deprecat', 'remove',
]

// Message types Devdy processes — schema diff targets
export const CODEX_SCHEMA_TYPES = [
  'CommandExecutionRequestApprovalParams',
  'FileChangeRequestApprovalParams',
  'PermissionsRequestApprovalParams',
  'ToolRequestUserInputParams',
  'McpServerElicitationRequestParams',
  'DynamicToolCall',
  'ThreadResume',
  'TurnStart',
  'TurnCompleted',
  'ItemCompleted',
  'AccountRateLimitsUpdated',
  'InitializeParams',
]

// -c keys Devdy passes to codex app-server
export const CODEX_C_KEYS = [
  'mcp_servers.__devdy.command=echo',
  'mcp_servers.__devdy.tool_timeout_sec=30',
  'mcp_servers.__devdy.default_tools_approval_mode=auto-edit',
  'features.shell_tool=false',
  'web_search=disabled',
  'allow_login_shell=false',
]

// --- Pure helpers (exported for tests) ---

/** Compare two X.Y.Z version strings. Returns -1 / 0 / 1. */
export function compareVersions(a, b) {
  const pa = a.split('.').map(Number)
  const pb = b.split('.').map(Number)
  for (let i = 0; i < 3; i++) {
    if ((pa[i] ?? 0) > (pb[i] ?? 0)) return 1
    if ((pa[i] ?? 0) < (pb[i] ?? 0)) return -1
  }
  return 0
}

/**
 * Parse a semver-headered markdown changelog.
 * Returns sections { version, header, relevantLines, devdyMatches } for
 * versions in the half-open range (fromVer, toVer] (oldest exclusive, newest inclusive).
 * fromVer may be null to get all sections up to and including toVer.
 */
export function parseChangelogSections(text, fromVer, toVer) {
  const sections = []
  let cur = null   // { version, header, lines }
  let inSub = false

  const finishSection = () => {
    if (!cur || !cur.lines.length) return
    const devdyMatches = cur.lines.filter(l => DEVDY_CLAUDE_APIS.some(api => l.includes(api)))
    sections.push({ version: cur.version, header: cur.header, relevantLines: cur.lines, devdyMatches })
    cur = null
  }

  for (const line of text.split('\n')) {
    const verM = line.match(/^#{1,3}\s+.*?v?(\d+\.\d+\.\d+)/)
    if (verM) {
      finishSection()
      const ver = verM[1]
      // Stop once we hit a version <= fromVer (changelog is descending)
      if (fromVer && compareVersions(ver, fromVer) <= 0) break
      const inRange = compareVersions(ver, toVer) <= 0
      cur = inRange ? { version: ver, header: line, lines: [] } : null
      inSub = false
      continue
    }
    if (!cur) continue

    // Sub-section heading (### Breaking Changes etc.)
    const subM = line.match(/^#{2,6}\s+(.+)/)
    if (subM) {
      inSub = /breaking|changed|removed|deprecated/i.test(subM[1])
      if (inSub) cur.lines.push(line)
      continue
    }
    if (inSub && line.trim()) cur.lines.push(line)
    // Even outside relevant sub-sections, capture lines mentioning Devdy APIs
    else if (!inSub && DEVDY_CLAUDE_APIS.some(api => line.includes(api))) cur.lines.push(line)
  }
  finishSection()
  return sections
}

/**
 * Filter codex release note text by relevant keywords.
 * Returns { highlighted: string[] }.
 */
export function highlightCodexNotes(text) {
  const keyRe = new RegExp(
    CODEX_KEYWORDS.map(k => k.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('|'),
    'i',
  )
  return { highlighted: text.split('\n').filter(l => keyRe.test(l)) }
}

/** Canonical content fingerprint — ignores key order and anyOf/oneOf index. */
function fingerprint(obj) {
  if (obj === null || typeof obj !== 'object') return JSON.stringify(obj)
  if (Array.isArray(obj)) return `[${obj.map(fingerprint).join(',')}]`
  const keys = Object.keys(obj).sort()
  return `{${keys.map(k => `${JSON.stringify(k)}:${fingerprint(obj[k])}`).join(',')}}`
}

function getProps(node) { return (node && node.properties) || {} }
function getRequired(node) { return new Set((node && node.required) || []) }

/**
 * Find a type definition in a JSON Schema.
 * Looks in $defs, definitions, then at root level.
 */
export function findSchemaDefinition(schema, name) {
  if (!schema || typeof schema !== 'object') return null
  const defs = schema.$defs ?? schema.definitions ?? {}
  if (defs[name]) return defs[name]
  if (schema.title === name) return schema
  return null
}

/** Resolve a $ref against its root schema (one level only). */
function resolveRef(def, root) {
  if (!def || typeof def !== 'object' || !def.$ref || !root) return def
  const name = def.$ref.replace(/^#\/\$defs\/|^#\/definitions\//, '')
  return findSchemaDefinition(root, name) ?? def
}

/** Collect immediate $ref names from a schema node (not transitive). */
function extractRefs(node) {
  const refs = new Set()
  function walk(n) {
    if (!n || typeof n !== 'object') return
    if (Array.isArray(n)) { for (const item of n) walk(item); return }
    if (typeof n.$ref === 'string') {
      refs.add(n.$ref.replace(/^#\/\$defs\/|^#\/definitions\//, ''))
      // Don't recurse into the $ref node itself — the closure loop handles transitivity.
      return
    }
    for (const v of Object.values(n)) walk(v)
  }
  walk(node)
  return refs
}

/**
 * Compute the full transitive closure of $ref-referenced definitions reachable
 * from typeNames within schema. Returns a merged $defs map containing the tracked
 * types plus all their dependencies so diffJsonSchema can resolve every $ref.
 */
export function collectRefClosure(schema, typeNames) {
  const allDefs = { ...(schema.$defs ?? {}), ...(schema.definitions ?? {}) }
  const visited = new Set(typeNames)
  const toVisit = [...typeNames]
  while (toVisit.length > 0) {
    const name = toVisit.pop()
    const def = allDefs[name]
    if (!def) continue
    for (const ref of extractRefs(def)) {
      if (!visited.has(ref)) { visited.add(ref); toVisit.push(ref) }
    }
  }
  const result = {}
  for (const name of visited) {
    if (allDefs[name]) result[name] = allDefs[name]
  }
  return result
}

/**
 * Recursively diff two field schemas and return an array of human-readable
 * change strings. Checks: enum value removal, type change, const change,
 * nested anyOf/oneOf variants (by content fingerprint), nested properties,
 * and array items. $refs are followed one level using the root schemas.
 */
export function diffFieldSchema(oldDef, newDef, path, oldRoot, newRoot, _visitedRefs = new Set()) {
  if (!oldDef || !newDef) return []
  // Cycle detection: track (oldRef, newRef) pairs to avoid infinite recursion on
  // self-referential schemas (e.g. Node.children items: { $ref: '#/$defs/Node' }).
  const oldRef = typeof oldDef === 'object' && !Array.isArray(oldDef) ? oldDef.$ref : undefined
  const newRef = typeof newDef === 'object' && !Array.isArray(newDef) ? newDef.$ref : undefined
  if (oldRef !== undefined || newRef !== undefined) {
    const pairKey = `${oldRef ?? ''}::${newRef ?? ''}`
    if (_visitedRefs.has(pairKey)) return []
    _visitedRefs = new Set(_visitedRefs)
    _visitedRefs.add(pairKey)
  }
  const od = resolveRef(oldDef, oldRoot)
  const nd = resolveRef(newDef, newRoot)
  if (!od || !nd) return []
  const changes = []

  // type change
  if (od.type !== undefined && nd.type !== undefined && od.type !== nd.type)
    changes.push(`${path}: type '${od.type}' → '${nd.type}'`)

  // const change
  if (od.const !== undefined && nd.const !== undefined && JSON.stringify(od.const) !== JSON.stringify(nd.const))
    changes.push(`${path}: const changed`)

  // enum: report removed values
  if (Array.isArray(od.enum)) {
    const newSet = new Set(Array.isArray(nd.enum) ? nd.enum.map(String) : [])
    for (const v of od.enum) {
      if (!newSet.has(String(v))) changes.push(`${path}: enum value removed: '${v}'`)
    }
  }

  // anyOf / oneOf — compare by content fingerprint, ignore index
  for (const key of ['anyOf', 'oneOf']) {
    const ov = od[key] ?? []
    const nv = nd[key] ?? []
    if (!ov.length && !nv.length) continue
    const nfps = new Set(nv.map(fingerprint))
    for (const v of ov) {
      if (!nfps.has(fingerprint(v)))
        changes.push(`${path} [${key} variant removed]: ${JSON.stringify(v).slice(0, 80)}`)
    }
  }

  // recursive properties
  const op = getProps(od)
  const np = getProps(nd)
  for (const f of Object.keys(op)) {
    if (f in np) changes.push(...diffFieldSchema(op[f], np[f], `${path}.${f}`, oldRoot, newRoot, _visitedRefs))
  }

  // array items
  if (od.items && nd.items)
    changes.push(...diffFieldSchema(od.items, nd.items, `${path}[items]`, oldRoot, newRoot, _visitedRefs))

  return changes
}

/**
 * Diff two JSON schema objects for the given type names.
 * Ignores position shifts inside anyOf / oneOf (matches variants by content).
 * Performs recursive field-schema comparison: enum removal, type/const changes,
 * nested anyOf/oneOf, nested properties, array items, $ref resolution.
 * Returns { [type]: { removedFields, newRequiredFields, newOptionalFields, changedFields } }.
 * Only types with actual changes are included.
 */
export function diffJsonSchema(oldSchema, newSchema, typeNames) {
  const result = {}
  for (const name of typeNames) {
    const od = findSchemaDefinition(oldSchema, name)
    const nd = findSchemaDefinition(newSchema, name)
    if (!od && !nd) continue
    if (!od) { result[name] = { added: true, removedFields: [], newRequiredFields: [], newOptionalFields: [], changedFields: [] }; continue }
    if (!nd) { result[name] = { removed: true, removedFields: [], newRequiredFields: [], newOptionalFields: [], changedFields: [] }; continue }

    const oldProps = getProps(od)
    const newProps = getProps(nd)
    const oldReq = getRequired(od)
    const newReq = getRequired(nd)

    const removedFields = []
    const newRequiredFields = []
    const newOptionalFields = []
    const changedFields = []

    for (const f of Object.keys(oldProps)) {
      if (!(f in newProps)) {
        removedFields.push(f)
      } else {
        if (!oldReq.has(f) && newReq.has(f)) newRequiredFields.push(`${f} (now required)`)
        // Recursive field schema diff
        const sub = diffFieldSchema(oldProps[f], newProps[f], f, oldSchema, newSchema)
        for (const c of sub) changedFields.push(c)
      }
    }
    for (const f of Object.keys(newProps)) {
      if (!(f in oldProps)) {
        if (newReq.has(f)) newRequiredFields.push(f)
        else newOptionalFields.push(f)
      }
    }

    // anyOf / oneOf — compare by content fingerprint, ignore index
    for (const key of ['anyOf', 'oneOf']) {
      const ov = od[key] ?? []
      const nv = nd[key] ?? []
      const nfps = new Set(nv.map(fingerprint))
      const ofps = new Set(ov.map(fingerprint))
      for (const v of ov) if (!nfps.has(fingerprint(v))) removedFields.push(`[${key} variant removed] ${JSON.stringify(v).slice(0, 80)}`)
      for (const v of nv) if (!ofps.has(fingerprint(v))) newOptionalFields.push(`[${key} variant added] ${JSON.stringify(v).slice(0, 80)}`)
    }

    if (removedFields.length || newRequiredFields.length || newOptionalFields.length || changedFields.length) {
      result[name] = { removedFields, newRequiredFields, newOptionalFields, changedFields }
    }
  }
  return result
}

// --- Arg parsing ---

export function parseArgs(argv) {
  const opts = {
    engine: null,  // null = all
    apply: false,
    report: null,
    summary: null,
    artifactDir: null,
    manifest: DEFAULT_MANIFEST,
  }
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i]
    const val = () => { const v = argv[++i]; if (!v || v.startsWith('--')) throw new Error(`${a} needs a value`); return v }
    if (a === '--engine') { opts.engine = val(); if (!['claude', 'codex', 'node'].includes(opts.engine)) throw new Error(`--engine must be claude, codex, or node`) }
    else if (a === '--apply') opts.apply = true
    else if (a === '--report') opts.report = val()
    else if (a === '--summary') opts.summary = val()
    else if (a === '--artifact-dir') opts.artifactDir = val()
    else if (a === '--manifest') opts.manifest = val()
    else throw new Error(`unknown arg ${a}`)
  }
  return opts
}

// --- Network helpers ---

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

async function downloadFile(url, dest) {
  const res = await fetch(url)
  if (!res.ok) throw new Error(`GET ${url}: HTTP ${res.status}`)
  writeFileSync(dest, Buffer.from(await res.arrayBuffer()))
}

// --- Upstream version fetchers ---

/** Fetch the latest stable @anthropic-ai/claude-agent-sdk version + CLI version. */
export async function fetchLatestClaude() {
  const dist = await getJson(`${REGISTRY}/${encodeURIComponent(SDK_PKG)}`)
  const sdkVersion = dist['dist-tags']?.latest
  if (!sdkVersion) throw new Error('no latest tag for claude SDK')
  const meta = await getJson(`${REGISTRY}/${encodeURIComponent(SDK_PKG)}/${sdkVersion}`)
  const cliVersion = meta.claudeCodeVersion
  if (!cliVersion) throw new Error(`SDK ${sdkVersion} has no claudeCodeVersion`)
  return { sdkVersion, cliVersion }
}

/** Fetch the latest stable @openai/codex version (skip pre-releases and platform-specific). */
export async function fetchLatestCodex() {
  const data = await getJson(`${REGISTRY}/${encodeURIComponent(CODEX_PKG)}`)
  const versions = Object.keys(data.versions ?? {})
    .filter(v => /^\d+\.\d+\.\d+$/.test(v))  // pure semver only — no suffixes
    .sort((a, b) => compareVersions(b, a))
  if (!versions.length) throw new Error('no stable codex versions found')
  return { version: versions[0] }
}

/** Fetch the latest Node LTS of a given major from nodejs.org. */
export async function fetchLatestNode(major) {
  const index = await getJson('https://nodejs.org/dist/index.json')
  const lts = index.filter(r => r.lts && r.files.includes('osx-arm64-tar'))
  const latestLtsMajor = Math.max(...lts.map(r => parseInt(r.version.slice(1))))
  const forMajor = lts
    .filter(r => r.version.startsWith(`v${major}.`))
    .sort((a, b) => compareVersions(b.version.slice(1), a.version.slice(1)))
  if (!forMajor.length) throw new Error(`no Node ${major} LTS release found`)
  return {
    version: forMajor[0].version.slice(1),
    hasNewerLtsMajor: latestLtsMajor > major,
    latestLtsMajor,
  }
}

// --- Changelog fetching ---

async function fetchClaudeChangelog(sdkVersion) {
  const url = `${REGISTRY}/@anthropic-ai/claude-agent-sdk/-/claude-agent-sdk-${sdkVersion}.tgz`
  const tmp = mkdtempSync(join(tmpdir(), 'engines-changelog-'))
  try {
    const tgz = join(tmp, 'sdk.tgz')
    await downloadFile(url, tgz)
    spawnSync('tar', ['-xzf', tgz, '-C', tmp, '--strip-components=1', 'package/CHANGELOG.md'], { stdio: 'ignore' })
    const p = join(tmp, 'CHANGELOG.md')
    return existsSync(p) ? readFileSync(p, 'utf8') : null
  } finally {
    rmSync(tmp, { recursive: true, force: true })
  }
}

// --- Codex GitHub releases ---

async function fetchCodexReleases(fromVersion, toVersion) {
  const r = spawnSync('gh', [
    'api', 'repos/openai/codex/releases', '--paginate',
    '--jq', '.[] | {tag_name, body}',
  ], { timeout: 30000, encoding: 'utf8' })
  if (r.status !== 0) return { error: (r.stderr ?? 'gh api failed').trim() }
  const releases = r.stdout.split('\n')
    .filter(l => l.trim())
    .map(l => { try { return JSON.parse(l) } catch { return null } })
    .filter(Boolean)
    .filter(r => {
      const m = r.tag_name.match(/^rust-v(\d+\.\d+\.\d+)$/)
      if (!m) return false
      const ver = m[1]
      return compareVersions(ver, fromVersion) > 0 && compareVersions(ver, toVersion) <= 0
    })
  return { releases }
}

// --- Codex binary analysis (schema diff + -c probe + features diff) ---

/** Download and extract a codex tarball, return the bin path and schema files.
 * Verifies dist.integrity (sha512) from the npm registry and codesign Team ID
 * (2DC432GLL2) before making the binary available for execution. Fail-closed:
 * throws on any verification failure so the binary is never run unverified.
 */
async function extractCodexBin(tmp, label, version) {
  const pkgDir = join(tmp, label)
  mkdirSync(pkgDir)
  const tgzFilename = `codex-${version}-darwin-arm64.tgz`
  const url = `${REGISTRY}/@openai/codex/-/${tgzFilename}`
  const tgz = join(tmp, `${label}.tgz`)

  // Fetch registry metadata and tarball in parallel (fastest); integrity check
  // is done against the downloaded bytes before extraction.
  const [, pkgMeta] = await Promise.all([
    downloadFile(url, tgz),
    getJson(`${REGISTRY}/${encodeURIComponent(CODEX_PKG)}`).catch(() => null),
  ])

  // Locate the dist.integrity for this exact tarball by scanning all versions.
  let integrity = null
  for (const info of Object.values(pkgMeta?.versions ?? {})) {
    const tarball = info?.dist?.tarball ?? ''
    if (tarball.endsWith(tgzFilename) || tarball === url) {
      integrity = info?.dist?.integrity ?? null
      break
    }
  }
  if (!integrity) throw new Error(`No integrity hash in npm registry for ${tgzFilename} — refusing to run`)
  if (!integrity.startsWith('sha512-')) throw new Error(`Unexpected integrity format: ${integrity}`)

  // sha512 verification before extraction
  const actual = createHash('sha512').update(readFileSync(tgz)).digest('base64')
  const expected = integrity.slice('sha512-'.length)
  if (actual !== expected) throw new Error(`Integrity mismatch for codex ${label}: expected ${expected.slice(0, 20)}…, got ${actual.slice(0, 20)}…`)

  // Extract only after integrity passes
  execFileSync('tar', ['-xzf', tgz, '-C', pkgDir, '--strip-components=1'], { stdio: 'ignore' })

  const bin = join(pkgDir, 'vendor/aarch64-apple-darwin/bin/codex')

  // Code-signature verification before running (macOS-only but this function is
  // only called on darwin, guarded by the caller).
  const verifySig = spawnSync('codesign', ['--verify', '--strict', bin], { encoding: 'utf8' })
  if (verifySig.status !== 0) throw new Error(`codesign --verify failed for codex ${label}: ${(verifySig.stderr ?? '').trim()}`)

  const dvResult = spawnSync('codesign', ['-dv', '--verbose=4', bin], { encoding: 'utf8' })
  const dvOut = `${dvResult.stdout ?? ''}${dvResult.stderr ?? ''}`
  if (!dvOut.includes('TeamIdentifier=2DC432GLL2')) throw new Error(
    `codex ${label} Team ID mismatch (expected 2DC432GLL2). codesign output: ${dvOut.slice(0, 400)}`,
  )

  return { bin, pkgDir }
}

function runCodexSchema(bin, schemaDir) {
  mkdirSync(schemaDir, { recursive: true })
  execFileSync(bin, ['app-server', 'generate-json-schema', '--out', schemaDir], { stdio: 'ignore', timeout: 30000 })
  const files = {}
  for (const f of readdirSync(schemaDir).filter(f => f.endsWith('.json')))
    files[f] = JSON.parse(readFileSync(join(schemaDir, f), 'utf8'))
  return files
}

/**
 * Full codex analysis: schema diff + -c probe on new binary + features diff.
 * Only runs on darwin; returns { skipped } otherwise.
 */
async function analyzeCodexBinaries(oldVersion, newVersion, artifactDir) {
  if (process.platform !== 'darwin') {
    return { skipped: true, reason: `macOS required (got ${process.platform})` }
  }
  const tmp = mkdtempSync(join(tmpdir(), 'engines-schema-'))
  try {
    const [oldInfo, newInfo] = await Promise.all([
      extractCodexBin(tmp, 'old', oldVersion),
      extractCodexBin(tmp, 'new', newVersion),
    ])

    // Schema generation
    const schemas = {}
    for (const [label, { bin }] of [['old', oldInfo], ['new', newInfo]]) {
      try {
        const files = runCodexSchema(bin, join(tmp, `schema-${label}`))
        schemas[label] = files
        if (artifactDir) {
          const dest = join(artifactDir, `codex-schema-${label}`)
          mkdirSync(dest, { recursive: true })
          for (const [f, obj] of Object.entries(files)) writeFileSync(join(dest, f), JSON.stringify(obj, null, 2))
        }
      } catch (e) {
        schemas[label] = { _error: e.message }
      }
    }

    let schemaDiff
    if (schemas.old._error || schemas.new._error) {
      schemaDiff = { error: `schema generation failed: ${schemas.old._error ?? schemas.new._error}` }
    } else {
      // Build a flat $defs map from all schema files for each label, then compute
      // the full transitive closure so $refs to secondary types are resolved correctly.
      const buildAllDefs = (label) => {
        const all = {}
        for (const schema of Object.values(schemas[label])) {
          if (schema._error) continue
          Object.assign(all, schema.$defs ?? schema.definitions ?? {})
        }
        return all
      }
      const oldClosure = collectRefClosure({ $defs: buildAllDefs('old') }, CODEX_SCHEMA_TYPES)
      const newClosure = collectRefClosure({ $defs: buildAllDefs('new') }, CODEX_SCHEMA_TYPES)
      schemaDiff = { diffs: diffJsonSchema({ $defs: oldClosure }, { $defs: newClosure }, CODEX_SCHEMA_TYPES) }
    }

    // -c probe on new binary
    const cArgs = []
    for (const kv of CODEX_C_KEYS) cArgs.push('-c', kv)
    const probeResult = spawnSync(newInfo.bin, [...cArgs, 'app-server'], {
      input: JSON.stringify({ jsonrpc: '2.0', method: 'initialize', id: 1,
        params: { protocolVersion: '2024-11-05', capabilities: {}, clientInfo: { name: 'devdy-probe', version: '0' } },
      }) + '\n',
      timeout: 10000, encoding: 'utf8',
      env: { PATH: process.env.PATH ?? '', NO_COLOR: '1' },
    })
    const probeOutput = `${probeResult.stdout ?? ''}${probeResult.stderr ?? ''}`
    if (artifactDir) writeFileSync(join(artifactDir, 'codex-probe.txt'), probeOutput)
    const probeWarnings = probeOutput.split('\n').filter(l => /unrecognized|unknown|deprecated|warning/i.test(l))

    // features list diff
    const runFeatures = bin => {
      const r = spawnSync(bin, ['features', 'list'], { timeout: 10000, encoding: 'utf8', env: { PATH: process.env.PATH ?? '', NO_COLOR: '1' } })
      return `${r.stdout ?? ''}${r.stderr ?? ''}`
    }
    const [oldFeat, newFeat] = [runFeatures(oldInfo.bin), runFeatures(newInfo.bin)]
    if (artifactDir) {
      writeFileSync(join(artifactDir, 'codex-features-old.txt'), oldFeat)
      writeFileSync(join(artifactDir, 'codex-features-new.txt'), newFeat)
    }
    const parseFeatures = text => {
      const m = {}
      for (const l of text.split('\n')) { const p = l.match(/^\s*(\S+)\s+(\S+)/); if (p) m[p[1]] = p[2] }
      return m
    }
    const [oldF, newF] = [parseFeatures(oldFeat), parseFeatures(newFeat)]
    const featChanges = []
    for (const [k, v] of Object.entries(newF)) {
      if (!(k in oldF)) featChanges.push(`+ ${k}: ${v} (new)`)
      else if (oldF[k] !== v) featChanges.push(`~ ${k}: ${oldF[k]} → ${v}`)
    }
    for (const k of Object.keys(oldF)) if (!(k in newF)) featChanges.push(`- ${k} (removed)`)

    return { schemaDiff, probeWarnings, featChanges }
  } finally {
    rmSync(tmp, { recursive: true, force: true })
  }
}

// --- Report building ---

const CHECKLISTS = {
  claude: `\n## Real-model test checklist (run locally before merging)\n
- [ ] \`(cd sidecar && node test-smoke.mjs)\`
- [ ] \`(cd sidecar && node test-input-closed.mjs)\`
- [ ] \`(cd sidecar && node test-askuserquestion.mjs)\`\n`,
  codex: `\n## Real-model test checklist (run locally before merging)\n
- [ ] \`(cd sidecar-codex && node test-smoke.mjs)\`
- [ ] \`(cd sidecar-codex && node test-deny-latency.mjs)\`
- [ ] \`(cd sidecar-codex && node test-resume.mjs)\`
- [ ] \`(cd sidecar-codex && node test-accept-edits.mjs)\`\n`,
  node: `\n## Real-model test checklist (run locally before merging)\n
- [ ] \`node --test sidecar-proxy/*.test.mjs\`
- [ ] \`(cd sidecar && node test-smoke.mjs)\`
- [ ] \`(cd sidecar && node test-mocked.mjs)\` (Node 26 compat)
- [ ] \`(cd sidecar-mcp && node test-todos.mjs)\` (node:sqlite compat)\n`,
}

function buildReport(results, engine) {
  const lines = [`# Engine upstream report — ${new Date().toISOString().slice(0, 10)}\n`]

  for (const { title, details } of results) {
    lines.push(`## ${title}\n`)

    if (details.changelog !== undefined) {
      if (!details.changelog) {
        lines.push('_CHANGELOG.md not found in tarball._\n')
      } else {
        const sections = details.changelogSections ?? []
        if (sections.length) {
          lines.push('### Breaking / Changed / Removed / Deprecated\n')
          for (const s of sections) {
            lines.push(`#### ${s.header}`)
            for (const l of s.relevantLines) {
              lines.push(s.devdyMatches.includes(l) ? `> ⚠️ **[Devdy API]** ${l}` : l)
            }
            lines.push('')
          }
        } else {
          lines.push('No Breaking / Changed / Removed / Deprecated entries found.\n')
        }
        lines.push(`> Devdy APIs checked: ${DEVDY_CLAUDE_APIS.join(', ')}\n`)
      }
    }

    if (details.releases !== undefined) {
      if (details.releasesError) {
        lines.push(`> Could not fetch codex releases: ${details.releasesError}\n`)
      } else if (!details.releases.length) {
        lines.push('No matching release notes found.\n')
      } else {
        lines.push('### Release notes (filtered by keyword)\n')
        for (const r of details.releases) {
          const { highlighted } = highlightCodexNotes(r.body ?? '')
          lines.push(`#### ${r.tag_name}`)
          if (highlighted.length) for (const l of highlighted) lines.push(`> ${l}`)
          else lines.push('_(no matching lines)_')
          lines.push('')
        }
      }
    }

    if (details.schemaDiff) {
      const { diffs, error, skipped, reason } = details.schemaDiff
      if (skipped) lines.push(`> Schema diff skipped: ${reason}\n`)
      else if (error) lines.push(`> Schema diff error: ${error}\n`)
      else if (diffs && Object.keys(diffs).length) {
        lines.push('### Schema changes\n')
        for (const [type, diff] of Object.entries(diffs)) {
          lines.push(`#### \`${type}\``)
          if (diff.added) lines.push('- **NEW TYPE**')
          if (diff.removed) lines.push('- **TYPE REMOVED**')
          for (const f of diff.removedFields ?? []) lines.push(`- Removed: \`${f}\``)
          for (const f of diff.newRequiredFields ?? []) lines.push(`- New required: \`${f}\``)
          for (const f of diff.changedFields ?? []) lines.push(`- Changed: \`${f}\``)
          lines.push('')
        }
      } else {
        lines.push('Schema: no breaking changes detected.\n')
      }
    }

    if (details.probe) {
      if (details.probe.warnings.length) {
        lines.push('### \`codex -c\` key warnings\n')
        for (const w of details.probe.warnings) lines.push(`- ${w}`)
        lines.push('')
      } else {
        lines.push('`codex -c` keys: no warnings.\n')
      }
    }

    if (details.featuresChanges) {
      if (details.featuresChanges.length) {
        lines.push('### `codex features list` diff\n')
        for (const c of details.featuresChanges) lines.push(`- ${c}`)
        lines.push('')
      } else {
        lines.push('`codex features list`: no changes.\n')
      }
    }

    if (details.nodeHash !== undefined) {
      lines.push(details.nodeHash ? `SHA-256: \`${details.nodeHash}\`\n` : '_Could not fetch SHA-256._\n')
    }
    if (details.newerLtsMajor) {
      lines.push(`> **Note:** Node ${details.newerLtsMajor} LTS is now available. Consider bumping the pinned major.\n`)
    }
  }
  if (engine && CHECKLISTS[engine]) lines.push(CHECKLISTS[engine])
  return lines.join('\n')
}

// --- Main ---

async function main() {
  let opts
  try { opts = parseArgs(process.argv.slice(2)) }
  catch (e) { console.error(`[engines-upstream] ${e.message}`); process.exit(2) }

  const manifest = JSON.parse(readFileSync(opts.manifest, 'utf8'))
  const sidecarPkg = JSON.parse(readFileSync(join(repoRoot, 'sidecar', 'package.json'), 'utf8'))
  const currentSdkRaw = sidecarPkg.dependencies?.[SDK_PKG] ?? ''
  const currentSdk = currentSdkRaw.replace(/^\^/, '')
  const currentCodex = manifest.codex?.version
  const currentNode = manifest.node?.version
  const nodeMajor = parseInt(currentNode?.split('.')[0] ?? '26')

  const engines = opts.engine ? [opts.engine] : ['claude', 'codex', 'node']

  // Fetch upstream in parallel
  const [latestClaude, latestCodex, latestNode] = await Promise.all([
    engines.includes('claude') ? fetchLatestClaude() : null,
    engines.includes('codex') ? fetchLatestCodex() : null,
    engines.includes('node') ? fetchLatestNode(nodeMajor) : null,
  ])

  const updates = []
  if (latestClaude && compareVersions(latestClaude.sdkVersion, currentSdk) > 0)
    updates.push({ engine: 'claude', current: currentSdk, latest: latestClaude.sdkVersion, cliCurrent: manifest.claude?.version, cliLatest: latestClaude.cliVersion })
  if (latestCodex && compareVersions(latestCodex.version, currentCodex) > 0)
    updates.push({ engine: 'codex', current: currentCodex, latest: latestCodex.version })
  if (latestNode && compareVersions(latestNode.version, currentNode) > 0)
    updates.push({ engine: 'node', current: currentNode, latest: latestNode.version, nodeInfo: latestNode })

  if (!updates.length) {
    console.log('[engines-upstream] up to date')
    if (opts.summary) writeFileSync(opts.summary, JSON.stringify({ hasUpdate: false }, null, 2))
    process.exit(0)
  }

  for (const u of updates) console.log(`[engines-upstream] ${u.engine}: ${u.current} → ${u.latest}`)

  if (opts.summary && updates.length === 1) {
    const u = updates[0]
    writeFileSync(opts.summary, JSON.stringify({ hasUpdate: true, engine: u.engine, current: u.current, latest: u.latest }, null, 2))
  } else if (opts.summary) {
    writeFileSync(opts.summary, JSON.stringify({ hasUpdate: true, updates: updates.map(u => ({ engine: u.engine, current: u.current, latest: u.latest })) }, null, 2))
  }

  if (opts.artifactDir) mkdirSync(opts.artifactDir, { recursive: true })

  // Collect report details
  const reportResults = []
  for (const u of updates) {
    const details = {}

    if (u.engine === 'claude') {
      const changelog = await fetchClaudeChangelog(u.latest).catch(e => { console.warn(`[engines-upstream] changelog fetch failed: ${e.message}`); return null })
      details.changelog = changelog
      if (changelog) details.changelogSections = parseChangelogSections(changelog, u.current, u.latest)
      reportResults.push({ title: `Claude SDK ${u.current} → ${u.latest} (CLI ${u.cliCurrent} → ${u.cliLatest})`, details })
    }

    if (u.engine === 'codex') {
      const relResult = await fetchCodexReleases(u.current, u.latest)
      details.releases = relResult.releases ?? []
      details.releasesError = relResult.error
      const analysis = await analyzeCodexBinaries(u.current, u.latest, opts.artifactDir)
      details.schemaDiff = analysis.schemaDiff ?? analysis  // may be { skipped }
      details.probe = analysis.probeWarnings !== undefined ? { warnings: analysis.probeWarnings } : undefined
      details.featuresChanges = analysis.featChanges
      reportResults.push({ title: `Codex ${u.current} → ${u.latest}`, details })
    }

    if (u.engine === 'node') {
      const dir = `node-v${u.latest}-darwin-arm64`
      const sums = await getText(`https://nodejs.org/dist/v${u.latest}/SHASUMS256.txt`).catch(() => '')
      const sha256line = sums.split('\n').find(l => l.endsWith(`  ${dir}.tar.gz`))
      details.nodeHash = sha256line?.split(/\s+/)[0] ?? null
      if (u.nodeInfo?.hasNewerLtsMajor) details.newerLtsMajor = u.nodeInfo.latestLtsMajor
      reportResults.push({ title: `Node.js ${u.current} → ${u.latest}`, details })
    }
  }

  // Apply
  if (opts.apply) {
    for (const u of updates) {
      console.log(`[engines-upstream] applying ${u.engine}...`)
      if (u.engine === 'claude') {
        const pkgPath = join(repoRoot, 'sidecar', 'package.json')
        const pkg = JSON.parse(readFileSync(pkgPath, 'utf8'))
        pkg.dependencies[SDK_PKG] = `^${u.latest}`
        writeFileSync(pkgPath, JSON.stringify(pkg, null, 2) + '\n')
        execFileSync('npm', ['install', '--ignore-scripts'], { cwd: join(repoRoot, 'sidecar'), stdio: 'inherit' })
        execFileSync('node', [join(repoRoot, 'scripts', 'engines-manifest.mjs'), 'update', '--claude-from-sdk'], { cwd: repoRoot, stdio: 'inherit' })
      } else if (u.engine === 'codex') {
        execFileSync('node', [join(repoRoot, 'scripts', 'engines-manifest.mjs'), 'update', '--codex', u.latest], { cwd: repoRoot, stdio: 'inherit' })
      } else if (u.engine === 'node') {
        execFileSync('node', [join(repoRoot, 'scripts', 'engines-manifest.mjs'), 'update', '--node', u.latest], { cwd: repoRoot, stdio: 'inherit' })
      }
    }
  }

  // Report
  if (opts.report) {
    writeFileSync(opts.report, buildReport(reportResults, opts.engine))
    console.log(`[engines-upstream] report → ${opts.report}`)
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch(e => { console.error(`[engines-upstream] fatal: ${e.message}`); process.exit(1) })
}
