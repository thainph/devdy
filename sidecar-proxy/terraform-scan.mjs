// Terraform config scanner for the Devdy terraform shim.
//
// Before a terraform call is sent to the broker, the shim scans the config for
// code that runs OUTSIDE Terraform — `data "external"`, `provisioner
// "local-exec"`, `data "http"` — because during `plan`/`validate`/`console` it
// would execute with the linked cloud credentials. The broker turns an
// otherwise-allowed evaluating command into an approval prompt when found.
//
// Scope: `*.tf` / `*.tf.json` in the working dir, recursively in LOCAL module
// sources (`source = "./..."` / `"../..."`), and everything under
// `.terraform/modules` (downloaded remote modules). Fail-closed: any read error
// or hitting a scan limit counts as detected.

import fs from 'node:fs'
import path from 'node:path'

const MAX_DEPTH = 12
const MAX_FILES = 2000
const MAX_HITS = 5

const HCL_PATTERNS = [
  [/\bdata\s+"external"/, 'data.external'],
  [/"local-exec"/, 'local-exec'],
  [/\bdata\s+"http"/, 'data.http'],
]

// .tf.json: a simple substring heuristic is enough (keys under "data" /
// "provisioner").
function jsonKinds(text) {
  const kinds = []
  const hasData = /"data"\s*:/.test(text)
  if (hasData && /"external"\s*:/.test(text)) kinds.push('data.external')
  if (/"local-exec"/.test(text)) kinds.push('local-exec')
  if (hasData && /"http"\s*:/.test(text)) kinds.push('data.http')
  return kinds
}

function hclKinds(text) {
  return HCL_PATTERNS.filter(([re]) => re.test(text)).map(([, kind]) => kind)
}

// Local module sources: only module blocks use `./` / `../` paths (provider
// sources look like `hashicorp/aws`), so a global match is sufficient.
function localSources(text, isJson) {
  const re = isJson
    ? /"source"\s*:\s*"(\.\.?\/[^"]*)"/g
    : /\bsource\s*=\s*"(\.\.?\/[^"]*)"/g
  const out = []
  for (const m of text.matchAll(re)) out.push(m[1])
  return out
}

/**
 * Resolve terraform's working dir: the `-chdir=<dir>` global option (only
 * valid before the subcommand), else `cwd`.
 * @param {string[]} argv
 * @param {string} cwd
 * @returns {string}
 */
export function terraformWorkDir(argv, cwd) {
  for (const a of argv) {
    if (!a.startsWith('-')) break // first positional = subcommand
    const m = /^--?chdir=(.*)$/.exec(a)
    if (m) return path.resolve(cwd, m[1])
  }
  return path.resolve(cwd)
}

// AWS provider / S3 backend keys that point at the user's local AWS config
// files (plan §3.5 / N2). Only these three are flagged in `.tf` files:
// `token` / `access_key` are also keys of github/vault/azurerm blocks and the
// regex scanner cannot tell blocks apart. Not anchored at line start, so a
// one-line block (`provider "aws" { shared_config_files = [...] }`) is caught;
// comments are NOT stripped here: a false positive only denies (fail-closed).
const TF_LOCAL_CONFIG_RE = /(?:^|[{;,\s])(shared_config_files|shared_credentials_files?)\s*=/m
const JSON_LOCAL_CONFIG_RE = /"(shared_config_files|shared_credentials_files|shared_credentials_file)"\s*:/

/**
 * Remove HCL comments (`# …`, `// …` to end of line, `/* … *\/`) while keeping
 * string literals intact (`"http://x"` is not a comment). Used only before
 * matching `profile`, so a commented-out profile cannot widen the account
 * set; an unterminated block comment strips to the end (narrows, never widens).
 * @param {string} text
 * @returns {string}
 */
export function stripHclComments(text) {
  let out = ''
  let i = 0
  const n = text.length
  while (i < n) {
    const c = text[i]
    if (c === '"') {
      let j = i + 1
      while (j < n && text[j] !== '"' && text[j] !== '\n') j += text[j] === '\\' ? 2 : 1
      out += text.slice(i, Math.min(j + 1, n))
      i = j + 1
    } else if (c === '#' || (c === '/' && text[i + 1] === '/')) {
      while (i < n && text[i] !== '\n') i++
    } else if (c === '/' && text[i + 1] === '*') {
      const end = text.indexOf('*/', i + 2)
      const stop = end < 0 ? n : end + 2
      out += text.slice(i, stop).replace(/[^\n]/g, '') // keep line numbers
      i = stop
    } else {
      out += c
      i++
    }
  }
  return out
}

/**
 * Walk every decoded key of a parsed JSON value (so `"\u0073hared_…"` is seen
 * as `shared_…`), calling `onKey(key, value)` for each object entry.
 * @param {unknown} v
 * @param {(key: string, value: unknown) => void} onKey
 */
function walkJsonKeys(v, onKey, depth = 0) {
  if (depth > 64 || v === null || typeof v !== 'object') return
  if (Array.isArray(v)) {
    for (const x of v) walkJsonKeys(x, onKey, depth + 1)
    return
  }
  for (const [k, x] of Object.entries(v)) {
    onKey(k, x)
    walkJsonKeys(x, onKey, depth + 1)
  }
}

/**
 * Decoded-key scan of a JSON document: which of `keys` appear, and the
 * literal string `profile` values. `null` when the text is not valid JSON.
 * @param {string} text
 * @param {string[]} keys
 * @returns {{keys: string[], profiles: string[]} | null}
 */
function jsonKeyScan(text, keys) {
  let doc
  try {
    doc = JSON.parse(text)
  } catch {
    return null
  }
  const found = []
  const profiles = []
  walkJsonKeys(doc, (k, x) => {
    if (keys.includes(k) && !found.includes(k)) found.push(k)
    if (k === 'profile' && typeof x === 'string') {
      const t = x.trim()
      if (t && !t.includes('${') && !t.includes('%{')) profiles.push(t)
    }
  })
  return { keys: found, profiles }
}

const TF_LOCAL_CONFIG_KEYS = ['shared_config_files', 'shared_credentials_files', 'shared_credentials_file']

// Literal `profile = "x"` (provider / backend). Interpolated values and
// commented-out lines are skipped.
const MAX_PROFILES = 32
function profileLiterals(text, isJson) {
  const re = isJson ? /"profile"\s*:\s*"([^"\n]*)"/g : /\bprofile\s*=\s*"([^"\n]*)"/g
  const out = []
  for (const m of (isJson ? text : stripHclComments(text)).matchAll(re)) {
    const v = m[1].trim()
    if (v && !v.includes('${') && !v.includes('%{')) out.push(v)
  }
  return out
}

/**
 * One walk over a terraform working dir (`*.tf` / `*.tf.json`, local module
 * sources, `.terraform/modules`) collecting:
 *   - `external`: code that runs outside Terraform (fail-closed);
 *   - `profiles`: literal AWS `profile` values (≤ 32, de-duplicated);
 *   - `localConfig`: `shared_*_file(s)` keys (fail-closed).
 * Hits are `relpath:kind`, at most 5 per kind.
 * @param {string} workDir
 * @returns {{external: {detected: boolean, hits: string[]}, profiles: string[], localConfig: {detected: boolean, hits: string[]}}}
 */
export function scanTerraformConfig(workDir) {
  const root = path.resolve(workDir)
  const external = { detected: false, hits: [] }
  const localConfig = { detected: false, hits: [] }
  const profiles = []
  let files = 0
  const visited = new Set()
  const label = (p) => path.relative(root, p) || path.basename(p)
  const add = (bucket, p, kind) => {
    bucket.detected = true
    if (bucket.hits.length < MAX_HITS) bucket.hits.push(`${label(p)}:${kind}`)
  }
  // A walk error is a hit for both fail-closed scans.
  const fail = (p, kind) => {
    add(external, p, kind)
    add(localConfig, p, kind)
  }
  let stopped = false

  // `recurseAll`: walk every subdir (used for .terraform/modules).
  const scanDir = (dir, depth, recurseAll) => {
    if (stopped) return
    if (depth > MAX_DEPTH) return fail(dir, 'scan-depth-limit')
    let real
    try {
      real = fs.realpathSync(dir)
    } catch {
      return fail(dir, 'unreadable')
    }
    if (visited.has(real)) return // cycle / shared module
    visited.add(real)
    let entries
    try {
      entries = fs.readdirSync(dir, { withFileTypes: true })
    } catch {
      return fail(dir, 'unreadable')
    }
    for (const e of entries) {
      if (stopped) return
      const p = path.join(dir, e.name)
      if (e.isDirectory()) {
        if (recurseAll) scanDir(p, depth + 1, true)
        continue
      }
      const isJson = e.name.endsWith('.tf.json')
      if (!isJson && !e.name.endsWith('.tf')) continue
      if (++files > MAX_FILES) {
        stopped = true
        return fail(dir, 'scan-file-limit')
      }
      let text
      try {
        text = fs.readFileSync(p, 'utf8')
      } catch {
        fail(p, 'unreadable')
        continue
      }
      for (const kind of isJson ? jsonKinds(text) : hclKinds(text)) add(external, p, kind)
      const found = profileLiterals(text, isJson)
      let localHit = (isJson ? JSON_LOCAL_CONFIG_RE : TF_LOCAL_CONFIG_RE).test(text)
      if (isJson) {
        // Decoded keys too: a `\u`-escaped key name defeats the regex.
        const decoded = jsonKeyScan(text, TF_LOCAL_CONFIG_KEYS)
        if (decoded === null) fail(p, 'unparseable-json')
        else {
          if (decoded.keys.length) localHit = true
          found.push(...decoded.profiles)
        }
      }
      if (localHit) add(localConfig, p, 'aws.local_config')
      for (const v of found) {
        if (profiles.length < MAX_PROFILES && !profiles.includes(v)) profiles.push(v)
      }
      for (const src of localSources(text, isJson)) {
        scanDir(path.resolve(path.dirname(p), src), depth + 1, false)
      }
    }
  }

  scanDir(root, 0, false)
  const downloaded = path.join(root, '.terraform', 'modules')
  if (fs.existsSync(downloaded)) scanDir(downloaded, 0, true)
  return { external, profiles, localConfig }
}

/**
 * Scan a terraform working dir for code that runs outside Terraform.
 * @param {string} workDir
 * @returns {{detected: boolean, hits: string[]}} hits are `relpath:kind`
 */
export function scanTerraformExternalCode(workDir) {
  return scanTerraformConfig(workDir).external
}

/**
 * Literal AWS `profile` values in a terraform working dir.
 * @param {string} workDir
 * @returns {string[]}
 */
export function scanTerraformAwsProfiles(workDir) {
  return scanTerraformConfig(workDir).profiles
}

// `-backend-config` keys flagged by the broker (plan §3.5): the three local
// AWS config keys plus static credentials (a backend-config file only
// configures the backend, so `token`/`access_key` there are AWS creds).
export const BACKEND_CONFIG_KEYS = [
  'shared_config_files',
  'shared_credentials_files',
  'shared_credentials_file',
  'access_key',
  'secret_key',
  'token',
]
const BACKEND_FILE_KEY_RE = new RegExp(`(?:^|[{;,\\s])(${BACKEND_CONFIG_KEYS.join('|')})\\s*=`, 'm')
const BACKEND_FILE_PROFILE_RE = /(?:^|[{;,\s])profile\s*=\s*"([^"\n]*)"/gm
// `-backend-config=backend.json`: terraform accepts JSON files too.
const BACKEND_JSON_KEY_RE = new RegExp(`"(${BACKEND_CONFIG_KEYS.join('|')})"\\s*:`)
const BACKEND_JSON_PROFILE_RE = /"profile"\s*:\s*"([^"\n]*)"/g

/**
 * Read the `-backend-config` values of a `terraform init` (`-backend-config=V`,
 * `--backend-config=V`, or `-backend-config V`). `k=v` values are checked by
 * key; anything else is a file (resolved against `-chdir`) read with the same
 * key regex — unreadable → hit (fail-closed). A `profile` value feeds the
 * account auto-inference instead of a hit.
 * @param {string[]} argv
 * @param {string} cwd
 * @param {(p: string) => string} [readFile]
 * @returns {{hits: string[], tfProfiles: string[]}}
 */
export function parseBackendConfigArgs(argv, cwd, readFile = (p) => fs.readFileSync(p, 'utf8')) {
  const hits = []
  const tfProfiles = []
  const cmdAt = argv.findIndex((a) => !a.startsWith('-'))
  if (cmdAt < 0 || argv[cmdAt].toLowerCase() !== 'init') return { hits, tfProfiles }
  const addHit = (h) => {
    if (!hits.includes(h) && hits.length < MAX_HITS) hits.push(h)
  }
  const addProfile = (v) => {
    const p = v.trim().replace(/^"(.*)"$/, '$1').trim()
    if (p && !p.includes('${') && !tfProfiles.includes(p) && tfProfiles.length < MAX_PROFILES) tfProfiles.push(p)
  }
  const workDir = terraformWorkDir(argv, cwd)
  for (let i = cmdAt + 1; i < argv.length; i++) {
    const a = argv[i]
    let v = null
    if (a === '-backend-config' || a === '--backend-config') v = argv[++i] ?? null
    else if (a.startsWith('-backend-config=')) v = a.slice('-backend-config='.length)
    else if (a.startsWith('--backend-config=')) v = a.slice('--backend-config='.length)
    if (v === null) continue
    const eq = v.indexOf('=')
    const key = eq > 0 ? v.slice(0, eq) : ''
    if (/^[A-Za-z_][A-Za-z0-9_]*$/.test(key)) {
      if (BACKEND_CONFIG_KEYS.includes(key)) addHit(`backend-config:${key}`)
      else if (key === 'profile') addProfile(v.slice(eq + 1))
      continue
    }
    let text
    try {
      text = readFile(path.resolve(workDir, v))
    } catch {
      addHit('backend-config:unreadable')
      continue
    }
    // Terraform does not go by the file extension, so every file gets both the
    // HCL and the JSON checks. Key guards run on the raw text (no comment
    // stripping: fail-closed).
    for (const re of [BACKEND_FILE_KEY_RE, BACKEND_JSON_KEY_RE]) {
      const m = re.exec(text)
      if (m) addHit(`backend-config:${m[1]}`)
    }
    for (const pm of stripHclComments(text).matchAll(BACKEND_FILE_PROFILE_RE)) addProfile(pm[1])
    for (const pm of text.matchAll(BACKEND_JSON_PROFILE_RE)) addProfile(pm[1])
    // Valid JSON: decoded keys as well (`\u`-escaped key names).
    const decoded = jsonKeyScan(text, BACKEND_CONFIG_KEYS)
    if (decoded) {
      for (const k of decoded.keys) addHit(`backend-config:${k}`)
      for (const pv of decoded.profiles) addProfile(pv)
    }
  }
  return { hits, tfProfiles }
}
