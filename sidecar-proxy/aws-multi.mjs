// AWS helpers for the terraform shim (plan terraform-multi-aws-accounts §3).
//
// terraform always runs against an AWS config file the shim writes into a
// fresh 0700 temp dir — never the user's ~/.aws, never a path taken from the
// env (G1). With several accounts (DEVDY_AWS_ACCOUNTS / `.tf` profile
// literals) every profile's `credential_process` is the devdy-aws-cred.mjs
// helper, which trades the broker grant for short-lived creds; no secret is
// written to a file, the env or argv.
//
// Every value that goes into the INI passes a whitelist (profile name, region,
// Devdy-controlled paths, an integer) — a newline would otherwise inject a
// `credential_process = <cmd>` line.

import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'

export const TEMP_PREFIX = 'devdy-tfaws-'
const STALE_MS = 60 * 60 * 1000

/** Error with a stable machine code (never carries a secret). */
export class AwsMultiError extends Error {
  constructor(code, message) {
    super(`${code}: ${message}`)
    this.code = code
  }
}

/**
 * AWS profile name usable in a generated config. Mirrors
 * `aws_multi::valid_profile_name` in Rust.
 * @param {string} name
 */
export function validProfileName(name) {
  return typeof name === 'string' && /^[A-Za-z0-9][A-Za-z0-9._@+-]{0,63}$/.test(name) && name !== 'default'
}

/**
 * AWS region shape (`ap-northeast-1`, `us-gov-west-1`, `cn-north-1`,
 * `eusc-de-east-1`). Mirrors
 * `aws_sandbox::valid_aws_region` in Rust.
 * @param {string} region
 */
export function validRegion(region) {
  return typeof region === 'string' && region.length <= 32 && /^[a-z]{2,4}(-[a-z]+)+-\d{1,2}$/.test(region)
}

/**
 * Parse `DEVDY_AWS_ACCOUNTS='<sel>[,<sel>|<profile>=<sel>]…'`. Unset/blank →
 * null. The first entry is the default account. Throws AwsMultiError on a
 * malformed value (the shim exits without asking the broker).
 * @param {string|undefined} value
 * @returns {null | {accounts: string[], aliases: {profile: string, account: string}[]}}
 */
export function parseAwsAccountsEnv(value) {
  const raw = (value ?? '').trim()
  if (!raw) return null
  if (raw.length > 4096 || /[\u0000-\u001f\u007f]/.test(raw)) {
    throw new AwsMultiError('aws_accounts_syntax', 'DEVDY_AWS_ACCOUNTS contains control characters or is too long')
  }
  const accounts = []
  const aliases = []
  for (const part of raw.split(',')) {
    const entry = part.trim()
    if (!entry) throw new AwsMultiError('aws_accounts_syntax', 'DEVDY_AWS_ACCOUNTS has an empty entry')
    const eq = entry.indexOf('=')
    if (eq < 0) {
      accounts.push(entry)
      continue
    }
    const profile = entry.slice(0, eq).trim()
    const account = entry.slice(eq + 1).trim()
    if (!validProfileName(profile)) {
      throw new AwsMultiError(
        'aws_invalid_profile_name',
        `"${profile.slice(0, 64)}" is not a usable AWS profile name (letters, digits, . _ @ + -; not "default")`,
      )
    }
    if (!account || account.includes('=')) {
      throw new AwsMultiError('aws_accounts_syntax', `entry "${profile}=" needs exactly one account after "="`)
    }
    accounts.push(account)
    aliases.push({ profile, account })
  }
  return { accounts, aliases }
}

/**
 * POSIX single-quote one token — valid for `sh -c` (AWS SDK Go v2) and
 * `shlex` (botocore). Throws on characters that cannot be quoted safely.
 * @param {string} s
 */
export function shQuote(s) {
  if (typeof s !== 'string' || !s || /['\n\r\0]/.test(s)) {
    throw new AwsMultiError('aws_invalid_path', 'a path for the AWS credential helper contains a quote or a newline')
  }
  return `'${s}'`
}

/**
 * The `credential_process` value for one account of a multi config.
 * @param {string} node absolute node binary
 * @param {string} helper absolute devdy-aws-cred.mjs
 * @param {string} dir the shim's temp dir (holds session.json)
 * @param {number} idx account index of the grant
 */
export function credentialProcessLine(node, helper, dir, idx) {
  if (!Number.isInteger(idx) || idx < 0 || idx > 64) throw new AwsMultiError('aws_invalid_index', 'bad account index')
  for (const p of [node, helper, dir]) {
    if (!path.isAbsolute(p)) throw new AwsMultiError('aws_invalid_path', 'credential helper paths must be absolute')
  }
  return `${shQuote(node)} ${shQuote(helper)} ${shQuote(dir)} ${idx}`
}

/**
 * The config of the single-account / no-AWS path: `[default]` plus the region
 * (same content as the run sandbox). Throws on an invalid region.
 * @param {string|null|undefined} region
 */
export function singleConfigIni(region) {
  if (region === undefined || region === null || region === '') return '[default]\n'
  if (!validRegion(region)) throw new AwsMultiError('aws_invalid_region', 'the linked AWS account has an invalid region')
  return `[default]\nregion = ${region}\n`
}

/**
 * The multi-account config: `[default]` = the default account, then one
 * `[profile <name>]` per generated name. Every name/region is re-validated.
 * @param {{node: string, helper: string, dir: string, accounts: {region: string}[], defaultIndex: number, profiles: {name: string, index: number}[]}} spec
 */
export function buildAwsConfigIni({ node, helper, dir, accounts, defaultIndex, profiles }) {
  if (!Array.isArray(accounts) || accounts.length === 0) throw new AwsMultiError('aws_multi_response', 'no accounts')
  const section = (header, idx) => {
    const acct = accounts[idx]
    if (!acct) throw new AwsMultiError('aws_multi_response', 'profile points at an unknown account')
    if (!validRegion(acct.region)) throw new AwsMultiError('aws_invalid_region', 'an AWS account has an invalid region')
    return `${header}\nregion = ${acct.region}\ncredential_process = ${credentialProcessLine(node, helper, dir, idx)}\n`
  }
  const out = [section('[default]', defaultIndex)]
  const seen = new Set()
  for (const p of profiles || []) {
    if (!validProfileName(p.name)) throw new AwsMultiError('aws_invalid_profile_name', 'the broker sent an unusable profile name')
    if (seen.has(p.name)) continue
    seen.add(p.name)
    out.push(section(`[profile ${p.name}]`, p.index))
  }
  return out.join('\n')
}

// Env that could redirect the AWS SDK away from the shim's config or send
// signed requests elsewhere (m10). AWS_CA_BUNDLE is kept on purpose (n6).
const AWS_ALWAYS_DROP = [
  'AWS_PROFILE',
  'AWS_DEFAULT_PROFILE',
  'AWS_WEB_IDENTITY_TOKEN_FILE',
  'AWS_ROLE_ARN',
  'AWS_ROLE_SESSION_NAME',
  'DEVDY_AWS_ACCOUNTS',
  'DEVDY_ORIGINAL_AWS_CONFIG_FILE',
  'DEVDY_ORIGINAL_AWS_SHARED_CREDENTIALS_FILE',
]
const AWS_DROP_PREFIXES = ['AWS_CONTAINER_', 'AWS_SSO_', 'AWS_ENDPOINT_URL', 'DEVDY_ORIGINAL_AWS_']
const AWS_KEY_ENV = ['AWS_ACCESS_KEY_ID', 'AWS_SECRET_ACCESS_KEY', 'AWS_SESSION_TOKEN']

/**
 * AWS part of a terraform child's env (pure; returns a new object):
 *   - always: config/credentials pinned into `dir`, SDK config on, IMDS off,
 *     profile/role/container/SSO/endpoint overrides dropped;
 *   - `single` (resp with key creds): keys + region injected as before;
 *   - `multi`: keys dropped (an unprofiled provider must use [default]), an
 *     inherited AWS_REGION/AWS_DEFAULT_REGION equal to `sandboxRegion` dropped
 *     so each profile's own region applies;
 *   - neither (Azure-only): only the pinning.
 * @param {Record<string, string|undefined>} env
 * @param {{dir: string, multi?: boolean, sandboxRegion?: string|null, single?: {aws_access_key_id?: string, aws_secret_access_key?: string, aws_session_token?: string, aws_region?: string}|null}} opts
 */
export function awsChildEnv(env, { dir, multi = false, sandboxRegion = null, single = null }) {
  const out = { ...env }
  for (const k of Object.keys(out)) {
    if (AWS_ALWAYS_DROP.includes(k) || AWS_DROP_PREFIXES.some((p) => k.startsWith(p))) delete out[k]
  }
  out.AWS_CONFIG_FILE = path.join(dir, 'config')
  out.AWS_SHARED_CREDENTIALS_FILE = path.join(dir, 'credentials')
  out.AWS_SDK_LOAD_CONFIG = '1'
  out.AWS_EC2_METADATA_DISABLED = 'true'
  if (multi) {
    for (const k of AWS_KEY_ENV) delete out[k]
    for (const k of ['AWS_REGION', 'AWS_DEFAULT_REGION']) {
      if (sandboxRegion && out[k] === sandboxRegion) delete out[k]
    }
  } else if (single && single.aws_access_key_id && single.aws_secret_access_key) {
    if (single.aws_region) {
      out.AWS_REGION = single.aws_region
      out.AWS_DEFAULT_REGION = single.aws_region
    }
    out.AWS_ACCESS_KEY_ID = single.aws_access_key_id
    out.AWS_SECRET_ACCESS_KEY = single.aws_secret_access_key
    if (single.aws_session_token) out.AWS_SESSION_TOKEN = single.aws_session_token
    else delete out.AWS_SESSION_TOKEN
  }
  return out
}

/**
 * Does a terraform allow carry AWS credentials (single keys, legacy profile
 * hand-off, or a multi grant)? (n2)
 * @param {object} resp
 */
export function hasAwsFromResp(resp) {
  return Boolean(
    (resp && resp.aws_access_key_id && resp.aws_secret_access_key) || (resp && resp.aws_profile) || (resp && resp.aws_multi),
  )
}

/**
 * Is a broker `aws_multi` block usable? (fail-closed on a missing field)
 * @param {any} m
 */
export function awsMultiValid(m) {
  return Boolean(
    m &&
      typeof m.grant === 'string' &&
      /^[0-9a-f]{64}$/.test(m.grant) &&
      Number.isInteger(m.default_index) &&
      Array.isArray(m.accounts) &&
      m.accounts.length > 0 &&
      m.default_index < m.accounts.length &&
      Array.isArray(m.profiles),
  )
}

/**
 * Create `$TMPDIR/devdy-tfaws-XXXX` (0700) with a `pid` file (0600). Files are
 * written exclusively with mode 0600. `cleanup()` removes the dir (idempotent).
 * @param {string} [tmp]
 */
export function makeTempAwsDir(tmp = os.tmpdir()) {
  const dir = fs.mkdtempSync(path.join(tmp, TEMP_PREFIX))
  fs.chmodSync(dir, 0o700)
  const write = (name, content) => {
    const fd = fs.openSync(path.join(dir, name), 'wx', 0o600)
    try {
      fs.writeSync(fd, content)
    } finally {
      fs.closeSync(fd)
    }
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
  write('pid', String(process.pid))
  return { dir, write, cleanup }
}

function pidAlive(pid) {
  try {
    process.kill(pid, 0)
    return true
  } catch (e) {
    return e && e.code === 'EPERM'
  }
}

/**
 * Remove orphaned `devdy-tfaws-*` dirs (a SIGKILLed shim): owned by this uid,
 * older than an hour, and whose shim pid is gone. Best effort, never throws.
 * @param {{tmp?: string, now?: number, isAlive?: (pid: number) => boolean}} [opts]
 */
export function sweepStaleDirs({ tmp = os.tmpdir(), now = Date.now(), isAlive = pidAlive } = {}) {
  let entries
  try {
    entries = fs.readdirSync(tmp, { withFileTypes: true })
  } catch {
    return
  }
  const uid = typeof process.getuid === 'function' ? process.getuid() : null
  for (const e of entries) {
    if (!e.isDirectory() || !e.name.startsWith(TEMP_PREFIX)) continue
    const dir = path.join(tmp, e.name)
    try {
      const st = fs.lstatSync(dir)
      if (uid !== null && st.uid !== uid) continue
      if (now - st.mtimeMs <= STALE_MS) continue
      let pid = NaN
      try {
        pid = Number.parseInt(fs.readFileSync(path.join(dir, 'pid'), 'utf8'), 10)
      } catch {
        // no pid file: treat as dead
      }
      if (Number.isInteger(pid) && pid > 0 && isAlive(pid)) continue
      fs.rmSync(dir, { recursive: true, force: true })
    } catch {
      // ignore
    }
  }
}

/** Matches terraform/SDK errors naming a profile missing from the config. */
const MISSING_PROFILE_RES = [/failed to get shared config profile,\s*([^\s"]+)/, /The config profile \((.+?)\) could not be found/]

/**
 * The profile name a terraform stderr chunk says is missing, if it passes the
 * profile-name whitelist (never echo arbitrary text).
 * @param {string} text
 * @returns {string|null}
 */
export function missingProfileFromStderr(text) {
  for (const re of MISSING_PROFILE_RES) {
    const m = re.exec(text)
    if (m && validProfileName(m[1])) return m[1]
  }
  return null
}

/**
 * Hint printed when terraform cannot find a profile.
 * @param {string} profile
 * @param {string|null} defaultLabel
 */
export function missingProfileHint(profile, defaultLabel) {
  const def = defaultLabel && validProfileName(defaultLabel) ? defaultLabel : '<default-label>'
  return (
    `devdy: terraform — AWS profile "${profile}" is not provided in this run. Map it to a Devdy AWS account:\n` +
    `  DEVDY_AWS_ACCOUNTS='${def},${profile}=<label>' terraform …\n` +
    '  (first entry = default account; list accounts with the devdy MCP tool cloud_accounts_list)\n'
  )
}
