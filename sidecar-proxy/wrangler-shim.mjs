// Devdy wrangler shim helpers (Cloudflare v1, E3 — see shim.mjs `run('wrangler')`).
//
// Pure-ish helpers used by the wrangler branch of shim.mjs:
//   - argv inspection (`--cwd`, `-e/--env`, `-c/--config`, agent-supplied `--env-file`);
//   - `account_id` of the selected wrangler config (toml / json / jsonc), best effort;
//   - the child env (strip + pin from the bundled cloudflare-env.json, never from env);
//   - the filtered `.env` file the real wrangler gets via `--env-file`.
//
// Why the `.env` filter: wrangler loads `.env`, `.env.local`, `.env.<env>`,
// `.env.<env>.local` of its cwd into process.env for EVERY command, filling any
// unset/empty variable — a project file could redirect the token Devdy hands out
// (CLOUDFLARE_API_BASE_URL, auth URLs, CLOUDFLARE_API_HEADERS, ...) or copy it
// into another variable via dotenv-expand (`FOO=${CLOUDFLARE_API_TOKEN}`). The
// shim parses each file with the SAME dotenv version wrangler bundles (module path
// handed out by the broker), drops dangerous keys, writes one 0600 temp file and
// passes it as the only `--env-file`.
//
// Hard rules: never log values from env files or the child env; fail closed.

import fs from 'node:fs'
import path from 'node:path'
import os from 'node:os'
import { createRequire } from 'node:module'
import { fileURLToPath } from 'node:url'

const HERE = path.dirname(fileURLToPath(import.meta.url))

/**
 * The bundled strip/pin lists. Read from the file next to this module, never
 * from env (an agent can set env per command).
 * @returns {{strip_prefixes: string[], strip_exact: string[], pin: Record<string,string>, sentinel_token: string}}
 */
export function loadCloudflareEnvSpec(file = path.join(HERE, 'cloudflare-env.json')) {
  const spec = JSON.parse(fs.readFileSync(file, 'utf8'))
  if (
    !Array.isArray(spec.strip_prefixes) ||
    !Array.isArray(spec.strip_exact) ||
    !spec.pin || typeof spec.pin !== 'object' ||
    typeof spec.sentinel_token !== 'string' || !spec.sentinel_token
  ) {
    throw new Error('invalid cloudflare-env.json')
  }
  return spec
}

/** Does `name` belong to the shared strip list (prefix or exact)? */
export function isCloudflareStripped(name, spec) {
  return spec.strip_exact.includes(name) || spec.strip_prefixes.some((p) => name.startsWith(p))
}

// ---------------------------------------------------------------------------
// argv

/**
 * What the wrangler argv selects. Only tokens before `--` are options (yargs
 * stops there). Repeated `--cwd`/`--env` make wrangler fail on its own
 * (`demandSingleValue`); the last one is reported here.
 * @param {string[]} argv
 * @returns {{cwd: string|null, env: string|null, config: string|null, envFile: boolean, positionals: string[], dashDash: number}}
 */
export function wranglerArgs(argv) {
  const out = { cwd: null, env: null, config: null, envFile: false, positionals: [], dashDash: -1 }
  // Global options that take a value (so their value is not a positional).
  const takesValue = new Set(['--cwd', '--config', '-c', '--env', '-e', '--env-file', '--envFile', '--profile'])
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i]
    if (a === '--') {
      out.dashDash = i
      break
    }
    const opt = optionValue(a, argv[i + 1])
    if (opt) {
      if (opt.consumedNext) i++
      switch (opt.name) {
        case 'cwd':
          out.cwd = opt.value
          break
        case 'env':
          out.env = opt.value
          break
        case 'config':
          // `dev`/`types` accept several configs; the first is the primary one.
          if (out.config === null) out.config = opt.value
          break
        case 'env-file':
          out.envFile = true
          break
      }
      continue
    }
    if (!a.startsWith('-')) out.positionals.push(a)
    else if (takesValue.has(a)) i++
  }
  return out
}

/**
 * Recognise `--cwd X`, `--cwd=X`, `-e X`, `-e=X`, `-e.X`-style short values,
 * `--config`/`-c`, and any spelling of `--env-file` (`--env-file`, `--envFile`,
 * `--env-file=`, `--no-env-file`).
 * @returns {{name: string, value: string|null, consumedNext: boolean}|null}
 */
function optionValue(a, next) {
  const long = /^--([A-Za-z][\w-]*)(?:=([\s\S]*))?$/.exec(a)
  if (long) {
    const raw = long[1]
    const name = kebab(raw.startsWith('no-') ? raw.slice(3) : raw)
    if (name === 'env-file' || name === 'env-files') return { name: 'env-file', value: long[2] ?? null, consumedNext: false }
    if (name === 'cwd' || name === 'env' || name === 'config') {
      if (long[2] !== undefined) return { name, value: long[2], consumedNext: false }
      return { name, value: next ?? null, consumedNext: next !== undefined }
    }
    return null
  }
  const short = /^-([ec])([\s\S]*)$/.exec(a)
  if (short) {
    const name = short[1] === 'e' ? 'env' : 'config'
    const rest = short[2]
    if (rest === '') return { name, value: next ?? null, consumedNext: next !== undefined }
    if (rest.startsWith('=')) return { name, value: rest.slice(1), consumedNext: false }
    if (/^\W/.test(rest)) return { name, value: rest, consumedNext: false }
  }
  return null
}

function kebab(s) {
  return s.replace(/[A-Z]/g, (c) => '-' + c.toLowerCase())
}

/** `dev`, `pages dev` and `types` read `.dev.vars` (or `.env*` next to the config). */
export function usesDevVars(positionals) {
  const [a, b] = positionals
  return a === 'dev' || a === 'types' || (a === 'pages' && b === 'dev')
}

/**
 * Insert `--env-file=<file>` before a `--` (or at the end). The `=` form keeps
 * yargs' array option from swallowing following positionals.
 */
export function withEnvFile(argv, file, dashDash) {
  const flag = `--env-file=${file}`
  if (dashDash < 0) return [...argv, flag]
  return [...argv.slice(0, dashDash), flag, ...argv.slice(dashDash)]
}

// ---------------------------------------------------------------------------
// wrangler config → account_id (best effort; any doubt → null)

const CONFIG_NAMES = ['wrangler.json', 'wrangler.jsonc', 'wrangler.toml']

/**
 * The config wrangler would use: `-c` (relative to the effective cwd), else the
 * first of wrangler.json/jsonc/toml found walking up from the effective cwd.
 * @returns {string|null}
 */
export function findWranglerConfig(cwd, config) {
  if (config) return path.resolve(cwd, config)
  let dir = path.resolve(cwd)
  for (;;) {
    for (const n of CONFIG_NAMES) {
      const p = path.join(dir, n)
      try {
        if (fs.statSync(p).isFile()) return p
      } catch {
        // keep looking
      }
    }
    const up = path.dirname(dir)
    if (up === dir) return null
    dir = up
  }
}

/**
 * `account_id` effective for `env` (env.<name>.account_id, inheriting the
 * top-level one) from a wrangler config file. Null when unreadable/unknown.
 * @param {string|null} file
 * @param {string|null} env
 * @returns {string|null}
 */
export function configAccountId(file, env) {
  if (!file) return null
  let text
  try {
    text = fs.readFileSync(file, 'utf8')
  } catch {
    return null
  }
  try {
    const ids = file.endsWith('.toml') ? tomlAccountIds(text, env) : jsonAccountIds(text, env)
    const v = (env && ids.env !== undefined ? ids.env : ids.top)
    return typeof v === 'string' && v.trim() ? v.trim() : null
  } catch {
    return null
  }
}

/** JSON / JSONC (comments, trailing commas). */
export function jsonAccountIds(text, env) {
  const obj = JSON.parse(stripJsonc(text))
  if (!obj || typeof obj !== 'object' || Array.isArray(obj)) throw new Error('not an object')
  const envObj = env && obj.env && typeof obj.env === 'object' ? obj.env[env] : undefined
  return {
    top: obj.account_id,
    env: envObj && typeof envObj === 'object' ? envObj.account_id : undefined,
  }
}

function stripJsonc(text) {
  let out = ''
  let i = 0
  const n = text.length
  while (i < n) {
    const c = text[i]
    if (c === '"') {
      let j = i + 1
      while (j < n && text[j] !== '"') j += text[j] === '\\' ? 2 : 1
      out += text.slice(i, j + 1)
      i = j + 1
    } else if (c === '/' && text[i + 1] === '/') {
      while (i < n && text[i] !== '\n') i++
    } else if (c === '/' && text[i + 1] === '*') {
      const end = text.indexOf('*/', i + 2)
      if (end < 0) throw new Error('unterminated comment')
      i = end + 2
    } else {
      out += c
      i++
    }
  }
  // Trailing commas (outside strings: strings were copied verbatim, but a `,`
  // followed by `}`/`]` can only be structural in valid JSON).
  return out.replace(/,(\s*[}\]])/g, '$1')
}

/**
 * Minimal TOML reader for `account_id` only: tracks table headers, dotted keys,
 * and skips every other value with string/bracket awareness (so a multi-line
 * string or array cannot fake a header or key). Throws on anything it does not
 * understand.
 */
export function tomlAccountIds(text, env) {
  const s = text.replace(/\r\n/g, '\n')
  let i = 0
  const n = s.length
  let table = []
  const res = { top: undefined, env: undefined }

  const skipWs = () => {
    while (i < n && (s[i] === ' ' || s[i] === '\t')) i++
  }
  const skipComment = () => {
    if (s[i] === '#') while (i < n && s[i] !== '\n') i++
  }
  const endOfLine = () => {
    skipWs()
    skipComment()
    if (i < n && s[i] !== '\n') throw new Error('trailing content')
    i++
  }
  const readKey = () => {
    const parts = []
    for (;;) {
      skipWs()
      if (s[i] === '"' || s[i] === "'") parts.push(readString())
      else {
        const m = /^[A-Za-z0-9_-]+/.exec(s.slice(i, i + 256))
        if (!m) throw new Error('bad key')
        parts.push(m[0])
        i += m[0].length
      }
      skipWs()
      if (s[i] === '.') {
        i++
        continue
      }
      return parts
    }
  }
  // Returns the decoded string; leaves i after the closing quote.
  const readString = () => {
    if (s.startsWith('"""', i) || s.startsWith("'''", i)) {
      const q = s.slice(i, i + 3)
      let j = i + 3
      for (;;) {
        const k = s.indexOf(q, j)
        if (k < 0) throw new Error('unterminated string')
        if (q === '"""') {
          // Skip an escaped quote: count preceding backslashes.
          let b = 0
          while (s[k - 1 - b] === '\\') b++
          if (b % 2 === 1) {
            j = k + 1
            continue
          }
        }
        let end = k + 3
        while (s[end] === q[0] && end - k < 5) end++ // up to two extra quotes belong to the content
        const raw = s.slice(i + 3, end - 3)
        i = end
        return raw // multi-line: content not decoded (never used as account_id)
      }
    }
    const q = s[i]
    let j = i + 1
    while (j < n && s[j] !== q && s[j] !== '\n') j += q === '"' && s[j] === '\\' ? 2 : 1
    if (s[j] !== q) throw new Error('unterminated string')
    const raw = s.slice(i, j + 1)
    i = j + 1
    return q === "'" ? raw.slice(1, -1) : JSON.parse(raw)
  }
  // Skips any value; returns it when it is a single-line string.
  const readValue = () => {
    skipWs()
    if (s[i] === '"' || s[i] === "'") {
      const multi = s.startsWith('"""', i) || s.startsWith("'''", i)
      const v = readString()
      return multi ? undefined : v
    }
    if (s[i] === '[' || s[i] === '{') {
      let depth = 0
      while (i < n) {
        const c = s[i]
        if (c === '"' || c === "'") {
          readString()
          continue
        }
        if (c === '#') {
          skipComment()
          continue
        }
        if (c === '[' || c === '{') depth++
        else if (c === ']' || c === '}') {
          depth--
          if (depth === 0) {
            i++
            return undefined
          }
        }
        i++
      }
      throw new Error('unterminated array/table')
    }
    const m = /^[^\s#,\]}]+/.exec(s.slice(i, i + 256))
    if (!m) throw new Error('bad value')
    i += m[0].length
    return undefined
  }
  const record = (keyPath, value) => {
    if (keyPath.length === 1 && keyPath[0] === 'account_id' && res.top === undefined) res.top = value
    if (env && keyPath.length === 3 && keyPath[0] === 'env' && keyPath[1] === env && keyPath[2] === 'account_id' && res.env === undefined) res.env = value
  }

  while (i < n) {
    skipWs()
    if (s[i] === '\n') {
      i++
      continue
    }
    if (s[i] === '#') {
      skipComment()
      continue
    }
    if (i >= n) break
    if (s[i] === '[') {
      const arrayTable = s[i + 1] === '['
      i += arrayTable ? 2 : 1
      const key = readKey()
      if (s[i] !== ']') throw new Error('bad header')
      i += 1
      if (arrayTable) {
        if (s[i] !== ']') throw new Error('bad header')
        i += 1
        table = ['\0array', ...key] // never matches account_id paths
      } else {
        table = key
      }
      endOfLine()
      continue
    }
    const key = readKey()
    if (s[i] !== '=') throw new Error('expected =')
    i++
    const v = readValue()
    record([...table, ...key], v)
    endOfLine()
  }
  return res
}

// ---------------------------------------------------------------------------
// .env files

/**
 * The env files wrangler would read for this invocation, in load order.
 *   - `main`: the global middleware's list in the effective cwd
 *     (`.env`, `.env.local`, `.env.<env>`, `.env.<env>.local`) → process.env.
 *   - `devVars` (dev / pages dev / types only): what the dev-vars loader would
 *     use next to the config: `.dev.vars.<env>` or `.dev.vars` (kept verbatim,
 *     no expansion) — or the config dir's `.env*` when the config is not in the
 *     cwd. Passing `--env-file` turns wrangler's own `.dev.vars` lookup off, so
 *     the shim carries those values over itself.
 * @returns {{main: string[], devVars: {files: string[], literal: boolean}}}
 */
export function envFileCandidates({ cwd, env, configFile, devCommand }) {
  const defaults = (dir) => {
    const names = ['.env', '.env.local']
    if (env !== null && env !== undefined) names.push(`.env.${env}`, `.env.${env}.local`)
    return names.map((f) => path.resolve(dir, f))
  }
  const main = defaults(cwd)
  const devVars = { files: [], literal: false }
  if (devCommand) {
    const configDir = configFile ? path.dirname(configFile) : path.resolve(cwd)
    const dv = path.join(configDir, '.dev.vars')
    const dvEnv = env ? [`${dv}.${env}`] : []
    const firstDevVars = [...dvEnv, dv].find((p) => {
      try {
        return readEnvFile(p) !== undefined
      } catch {
        return true // unreadable: picked, so readEnvFiles reports the error
      }
    })
    if (firstDevVars) {
      devVars.files = [firstDevVars]
      devVars.literal = true
    } else if (path.resolve(configDir) !== path.resolve(cwd)) {
      devVars.files = defaults(configDir)
    }
  }
  return { main, devVars }
}

/**
 * Read an env file like wrangler does (UTF-8, fatal; NUL rejected).
 * @returns {string|undefined} undefined when the file does not exist
 * @throws on any other read error or invalid encoding (shim: fail closed)
 */
export function readEnvFile(file) {
  let buf
  try {
    buf = fs.readFileSync(file)
  } catch (e) {
    if (e && (e.code === 'ENOENT' || e.code === 'ENOTDIR')) return undefined
    throw e
  }
  const text = new TextDecoder('utf-8', { fatal: true }).decode(buf)
  if (text.includes('\0')) throw new Error('NUL in env file')
  return text
}

/**
 * Read every candidate file up front (before the broker request, so a read
 * error can be reported as `cf_env_file_error`). The texts are reused after
 * the allow, so the filter works on exactly what was checked.
 * @returns {{texts: Map<string,string>, error: boolean}}
 */
export function readEnvFiles(files) {
  const texts = new Map()
  let error = false
  for (const f of files) {
    try {
      const t = readEnvFile(f)
      if (t !== undefined) texts.set(f, t)
    } catch {
      error = true
    }
  }
  return { texts, error }
}

// `$NAME`, `${NAME...}` — every identifier that follows a `$` (dotenv-expand
// syntax incl. `${A:-$B}` defaults).
const REF_RE = /\$\{?([A-Za-z_][A-Za-z0-9_]*)/g

/** Does a value reference a strip-listed variable (plan 4.3: `${CLOUDFLARE_…}`)? */
export function referencesStripped(value, spec) {
  for (const m of value.matchAll(REF_RE)) if (isCloudflareStripped(m[1], spec)) return true
  return false
}

/**
 * Serialize one entry so dotenv parses it back to exactly `value`: single
 * quotes are literal (no escapes) and may span lines, then backticks; double
 * quotes would turn `\n` into a newline. Null when no quoting is lossless.
 */
export function serializeEntry(key, value) {
  // A trailing backslash would escape the closing quote of every quoted form.
  if (!value.endsWith('\\')) {
    if (!value.includes("'")) return `${key}='${value}'`
    if (!value.includes('`')) return `${key}=\`${value}\``
    if (!value.includes('"') && !/\\[nr]/.test(value)) return `${key}="${value}"`
  }
  // Unquoted: no comment marker, newline, surrounding blanks or leading quote.
  if (value !== '' && !/[#\r\n]/.test(value) && value.trim() === value && !/^['"`]/.test(value)) {
    return `${key}=${value}`
  }
  return null
}

export class EnvFileError extends Error {}

// Startup-time env of the wrangler node process itself (loader, dynamic
// linker, libuv, OpenSSL). Native wrangler only sees `.env` values at runtime,
// so these never move from the env file into the real exec env.
const STARTUP_SENSITIVE = /^(?:NODE_(?!ENV$)|DYLD_|LD_|UV_|OPENSSL_|SSL_CERT_)/

/**
 * Build the filtered env file (and, for dev commands with a separate dev-vars
 * source, the env additions) for the real wrangler.
 *
 * Two modes, matching what wrangler would read without the shim:
 *   - single file (default): the cwd `.env*` set, filtered → `--env-file`.
 *     wrangler's process env and (dev) Worker vars come from it exactly as from
 *     the original files.
 *   - split (`dev` / `pages dev` / `types` whose dev vars come from
 *     `.dev.vars[.<env>]`, or from `.env*` in a config dir other than the cwd):
 *     natively wrangler's process env gets the cwd `.env*` while the Worker gets
 *     only the dev-vars source. One `--env-file` feeds both, so the cwd `.env*`
 *     values are expanded here (same dotenv-expand, same precedence: a non-empty
 *     process value wins) and put into the child's real env, and the file holds
 *     only the dev-vars source → the Worker sees exactly its native vars.
 *     Residual deviations: wrangler's own process env additionally holds the
 *     (filtered) dev-vars keys; cwd `.env` keys matching STARTUP_SENSITIVE stay in
 *     the file (so they also become Worker vars); with `secrets.required` in the
 *     config wrangler fills missing required keys from process env, which now
 *     includes the cwd `.env` values.
 *
 * Every source — `.env*` and `.dev.vars*` alike — goes through the strip list
 * and the expansion taint check.
 * @param {object} o
 * @param {{texts: Map<string,string>}} o.read  files read up front
 * @param {{main: string[], devVars: {files: string[], literal: boolean}}} o.candidates
 * @param {(text: string) => Record<string,string>} o.parse    dotenv.parse (wrangler's version)
 * @param {(opts: {parsed: Record<string,string>, processEnv: Record<string,string>}) => unknown} o.expand  dotenv-expand expand
 * @param {Record<string,string|undefined>} o.childEnv  the env wrangler will run with
 * @param {object} o.spec   cloudflare-env.json
 * @returns {{content: string, env: Record<string,string|undefined>, split: boolean, dropped: string[]}}
 *   env = childEnv plus the split-mode additions; dropped = key names only (never values)
 */
export function buildFilteredEnv({ read, candidates, parse, expand, childEnv, spec }) {
  const dropped = new Set()
  /** @returns {[string, string][]} */
  const collect = (files, literal) => {
    const entries = []
    for (const file of files) {
      const text = read.texts.get(file)
      if (text === undefined) continue
      let parsed
      try {
        parsed = parse(text)
      } catch {
        throw new EnvFileError('unparsable env file')
      }
      for (const [k, v0] of Object.entries(parsed)) {
        const v = String(v0)
        if (isCloudflareStripped(k, spec) || (!literal && referencesStripped(v, spec))) {
          dropped.add(k)
          continue
        }
        // `.dev.vars` is never expanded by wrangler: escape every `$`
        // (dotenv-expand turns `\$` back into `$`).
        entries.push([k, literal ? escapeDollars(v) : v])
      }
    }
    return entries
  }

  const split = candidates.devVars.files.length > 0
  if (!split) {
    const entries = taintFree(collect(candidates.main, false), childEnv, { parse, expand, spec, dropped })
    return { content: render(entries), env: { ...childEnv }, split, dropped: [...dropped] }
  }

  // Split: cwd `.env*` → real env (expanded like wrangler's global middleware).
  const mainEntries = taintFree(collect(candidates.main, false), childEnv, { parse, expand, spec, dropped })
  const parsed = parse(render(mainEntries))
  const processEnv = { ...childEnv }
  expand({ parsed, processEnv })
  const env = { ...childEnv }
  const fileEntries = []
  for (const k of Object.keys(parsed)) {
    const v = String(processEnv[k] ?? '')
    if (STARTUP_SENSITIVE.test(k)) fileEntries.push([k, escapeDollars(v)])
    else env[k] = v
  }
  // Defence in depth: nothing tainted may have reached the real env.
  const token = childEnv.CLOUDFLARE_API_TOKEN
  if (token && token !== spec.sentinel_token) {
    for (const [k, v] of Object.entries(env)) {
      if (k !== 'CLOUDFLARE_API_TOKEN' && String(v).includes(token)) throw new EnvFileError('token copied into env')
    }
  }
  fileEntries.push(...collect(candidates.devVars.files, candidates.devVars.literal))
  const entries = taintFree(fileEntries, env, { parse, expand, spec, dropped })
  return { content: render(entries), env, split, dropped: [...dropped] }
}

function escapeDollars(v) {
  return v.replace(/\$/g, '\\$')
}

/**
 * Expansion can assemble a reference from pieces (`P={CLOUDFLARE_API_TOKEN}`,
 * `B=$${P}`) or pull one from the agent's own env. Replay wrangler's expansion
 * with a marker in place of every strip-listed variable the child will have,
 * and drop any key whose expanded value carries a marker; repeat until stable.
 * Also checks that the rendered file parses back to exactly `entries`.
 */
function taintFree(entries, env, { parse, expand, spec, dropped }) {
  const markers = []
  const markedEnv = {}
  for (const [k, v] of Object.entries(env)) {
    if (v === undefined) continue
    if (isCloudflareStripped(k, spec)) {
      const mk = `\u0001devdy-marker-${markers.length}\u0001`
      markers.push(mk)
      markedEnv[k] = mk
    } else {
      markedEnv[k] = v
    }
  }
  let content = render(entries)
  const want = {}
  for (const [k, v] of entries) want[k] = v
  if (JSON.stringify(Object.entries(parse(content))) !== JSON.stringify(Object.entries(want))) {
    throw new EnvFileError('env file round-trip mismatch')
  }
  for (let round = 0; round < 64; round++) {
    const parsed = parse(content)
    expand({ parsed, processEnv: { ...markedEnv } })
    const tainted = Object.keys(parsed).filter((k) => markers.some((mk) => String(parsed[k]).includes(mk)))
    if (tainted.length === 0) return entries
    for (const k of tainted) dropped.add(k)
    entries = entries.filter(([k]) => !tainted.includes(k))
    content = render(entries)
  }
  throw new EnvFileError('env file expansion did not settle')
}

function render(entries) {
  let out = ''
  for (const [k, v] of entries) {
    const line = serializeEntry(k, v)
    if (line === null) throw new EnvFileError('unrepresentable env value')
    out += line + '\n'
  }
  return out
}

/**
 * The real child env: strip (shared list) → pin → token (or sentinel) →
 * account → XDG config dir. HOME is kept (build steps, npm, git).
 */
export function wranglerChildEnv(baseEnv, resp, spec) {
  const env = { ...baseEnv }
  for (const k of Object.keys(env)) if (isCloudflareStripped(k, spec)) delete env[k]
  Object.assign(env, spec.pin)
  env.CLOUDFLARE_API_TOKEN = resp.cloudflare_api_token || spec.sentinel_token
  if (resp.cloudflare_account_id) env.CLOUDFLARE_ACCOUNT_ID = resp.cloudflare_account_id
  env.XDG_CONFIG_HOME = resp.cloudflare_empty_dir
  return env
}

/** Fields every wrangler `allow` must carry (contracts §2). */
export const WRANGLER_REQUIRED_FIELDS = ['wrangler_node', 'wrangler_entry', 'dotenv_entry', 'dotenv_expand_entry', 'cloudflare_empty_dir']

/** All required broker fields present, absolute and existing? */
export function wranglerResponseValid(resp) {
  for (const f of WRANGLER_REQUIRED_FIELDS) {
    const v = resp && resp[f]
    if (typeof v !== 'string' || !v || !path.isAbsolute(v)) return false
    try {
      fs.statSync(v)
    } catch {
      return false
    }
  }
  return true
}

/** Load dotenv / dotenv-expand from the broker-given absolute paths. */
export function loadDotenvModules(resp) {
  const req = createRequire(import.meta.url)
  const dotenv = req(resp.dotenv_entry)
  const dotenvExpand = req(resp.dotenv_expand_entry)
  const parse = dotenv && (dotenv.parse || dotenv.default?.parse)
  const expand = dotenvExpand && (dotenvExpand.expand || dotenvExpand.default?.expand)
  if (typeof parse !== 'function' || typeof expand !== 'function') throw new Error('bad dotenv modules')
  return { parse, expand }
}

/**
 * Write the filtered content to `$TMPDIR/devdy-wrangler-<rand>/.env` (dir 0700,
 * file 0600). Returns the paths; `cleanup()` removes the dir.
 */
export function writeTempEnvFile(content) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'devdy-wrangler-'))
  const file = path.join(dir, '.env')
  const fd = fs.openSync(file, 'wx', 0o600)
  try {
    fs.writeSync(fd, content)
  } finally {
    fs.closeSync(fd)
  }
  let done = false
  const cleanup = () => {
    if (done) return
    done = true
    try {
      fs.rmSync(dir, { recursive: true, force: true })
    } catch {
      // best effort
    }
  }
  return { dir, file, cleanup }
}
