// Devdy gh/glab/aws/az/terraform/wrangler shim core (GĐ3).
//
// A tiny wrapper placed at the FRONT of the sidecar PATH under the names
// `gh`/`glab`/`aws`/`az`/`terraform`. Every invocation asks the Devdy broker (over
// a per-run Unix socket) whether the call is allowed and, if so, receives
// credentials for the project's linked account. The real binary is then executed
// with credentials injected ONLY into that child process's environment.
//
// Azure: the broker returns the linked account's isolated AZURE_CONFIG_DIR (the
// Devdy-managed az session, incl. its plaintext token cache, lives there) plus
// tenant/subscription ids; the
// sidecar itself only ever sees an empty AZURE_CONFIG_DIR. terraform gets AWS
// and/or Azure (azurerm uses Azure CLI auth) depending on what is linked.
//
// Cloudflare (wrangler): the broker returns the Devdy-managed node + wrangler
// entry (never resolved from PATH), the dotenv modules wrangler bundles, an empty
// XDG config dir and — for commands that need it — a short-lived OAuth access
// token. The child env is stripped/pinned from the bundled cloudflare-env.json
// and the project's `.env*` files reach wrangler only through a filtered
// `--env-file` (see wrangler-shim.mjs).
//
// Hard rules (frozen):
//   - NEVER log/write credentials anywhere (no console, no stderr, no file).
//   - Fail-closed: any misconfiguration/denial/error => non-zero exit, the real
//     binary is NOT run.
//   - Self-exclude the shim dir from PATH when resolving the real binary so the
//     shim never re-invokes itself (infinite recursion).
//   - Strip DEVDY_BROKER_SOCK / DEVDY_PROJECT_ID from the child env so the
//     socket path never leaks to child tools.

import net from 'node:net'
import { spawn, execFileSync } from 'node:child_process'
import path from 'node:path'
import fs from 'node:fs'
import os, { constants as osConstants } from 'node:os'
import { scanTerraformConfig, terraformWorkDir, parseBackendConfigArgs } from './terraform-scan.mjs'
import {
  AwsMultiError,
  parseAwsAccountsEnv,
  validProfileName,
  singleConfigIni,
  buildAwsConfigIni,
  awsChildEnv,
  awsMultiValid,
  makeTempAwsDir,
  sweepStaleDirs,
  missingProfileFromStderr,
  missingProfileHint,
} from './aws-multi.mjs'
import { scanPostedText } from './ai-trace.mjs'
import {
  loadCloudflareEnvSpec,
  wranglerArgs,
  usesDevVars,
  withEnvFile,
  findWranglerConfig,
  configAccountId,
  envFileCandidates,
  readEnvFiles,
  buildFilteredEnv,
  wranglerChildEnv,
  wranglerResponseValid,
  loadDotenvModules,
  writeTempEnvFile,
  EnvFileError,
} from './wrangler-shim.mjs'

// Distinct exit codes so failures are debuggable without leaking anything.
const EXIT_NOT_CONFIGURED = 97 // broker env missing
const EXIT_BROKER_UNREACHABLE = 98 // could not talk to broker
const EXIT_DENIED = 99 // broker denied by policy / fail-closed
const EXIT_REAL_NOT_FOUND = 96 // real tool not on PATH
const EXIT_EXEC_FAILED = 95 // spawning the real binary failed

/**
 * Ask the broker for a decision. Sends one NDJSON request line, reads one
 * NDJSON response line.
 * @param {string} sockPath
 * @param {{project_id: string, tool: string, argv: string[], host: string|null, run_id?: string|null, account?: string|null, username?: string, aws_account?: string|null, aws_profile?: string, azure_account?: string|null, tf_external_code?: boolean, tf_external_hits?: string[], ai_trace_hits?: string[]}} req
 * @returns {Promise<{decision: string, reason?: string, token?: string, aws_access_key_id?: string, aws_secret_access_key?: string, aws_session_token?: string, aws_profile?: string, aws_region?: string, aws_account_label?: string, azure_config_dir?: string, azure_tenant_id?: string, azure_subscription_id?: string}>}
 */
export function ask(sockPath, req) {
  return new Promise((resolve, reject) => {
    const conn = net.createConnection(sockPath)
    let buf = ''
    let settled = false
    const done = (fn, arg) => {
      if (settled) return
      settled = true
      try {
        conn.destroy()
      } catch {
        // ignore
      }
      fn(arg)
    }
    // Decode as a stream: a multi-byte character split across chunks stays intact.
    conn.setEncoding('utf8')
    conn.on('connect', () => {
      conn.write(JSON.stringify(req) + '\n')
    })
    conn.on('data', (d) => {
      buf += d
      const nl = buf.indexOf('\n')
      if (nl >= 0) {
        try {
          done(resolve, JSON.parse(buf.slice(0, nl)))
        } catch (e) {
          done(reject, e)
        }
      }
    })
    conn.on('error', (e) => done(reject, e))
    conn.on('close', () => {
      if (!settled) done(reject, new Error('broker closed connection'))
    })
    // No inactivity timeout: a write op that needs approval keeps the socket
    // idle while the user decides, and a visible prompt must never be silently
    // denied (the broker re-alerts the user instead). This process's lifetime is
    // bounded by its caller (e.g. the Bash tool timeout); when it dies, the
    // broker sees the disconnect and withdraws the prompt.
  })
}

/**
 * Like {@link ask}, but the connection stays open after the response until
 * `close()` is called. terraform holds it for the child's whole life: the
 * broker revokes the multi-account grant when this connection closes (also
 * when the shim is SIGKILLed — the kernel closes the socket).
 * @param {string} sockPath
 * @param {object} req
 * @returns {Promise<{resp: any, close: () => void}>}
 */
export function askAndHold(sockPath, req) {
  return new Promise((resolve, reject) => {
    const conn = net.createConnection(sockPath)
    let buf = ''
    let settled = false
    const close = () => {
      try {
        conn.destroy()
      } catch {
        // ignore
      }
    }
    conn.setEncoding('utf8')
    conn.on('connect', () => conn.write(JSON.stringify(req) + '\n'))
    conn.on('data', (d) => {
      if (settled) return
      buf += d
      const nl = buf.indexOf('\n')
      if (nl < 0) return
      settled = true
      try {
        resolve({ resp: JSON.parse(buf.slice(0, nl)), close })
      } catch (e) {
        close()
        reject(e)
      }
    })
    conn.on('error', (e) => {
      if (!settled) {
        settled = true
        reject(e)
      }
    })
    conn.on('close', () => {
      if (!settled) {
        settled = true
        reject(new Error('broker closed connection'))
      }
    })
  })
}

/**
 * Resolve the real tool binary by scanning PATH with the shim's own
 * directory removed, so we never re-invoke the shim.
 * @param {string} tool
 * @returns {string|null}
 */
function resolveReal(tool) {
  const dirs = pathWithoutDir(process.env.PATH, shimDir()).split(path.delimiter)
  for (const d of dirs) {
    if (!d) continue
    const candidate = path.join(d, tool)
    try {
      fs.accessSync(candidate, fs.constants.X_OK)
      return candidate
    } catch {
      // not here; keep looking
    }
  }
  return null
}

// Non-prefixed managed-identity env honored by Azure SDKs / azurerm.
const AZURE_IDENTITY_ENV = ['MSI_ENDPOINT', 'MSI_SECRET', 'IDENTITY_ENDPOINT', 'IDENTITY_HEADER']

// Terraform CLI env that could change what a policy-approved command does
// (`TF_CLI_ARGS_init=-migrate-state` smuggles flags past the policy) or load
// unvetted config/providers.
const TERRAFORM_UNSAFE_ENV = ['TF_CLI_CONFIG_FILE', 'TERRAFORM_CONFIG', 'TF_PLUGIN_CACHE_DIR']

/**
 * Drop inherited env that could redirect an az/terraform child away from the
 * broker-provided account, BEFORE our own values are injected:
 *   - every `AZURE_*` (az reads config from AZURE_<SECTION>_<KEY>, e.g.
 *     AZURE_EXTENSION_DIR loads arbitrary Python) and every `ARM_*` (azurerm
 *     auth/endpoint overrides such as ARM_METADATA_HOSTNAME), plus MSI/identity
 *     endpoints;
 *   - terraform only: `TF_CLI_ARGS*`, CLI config / plugin cache overrides.
 * Mutates and returns `env`. Never inspects values.
 * @param {Record<string, string|undefined>} env
 * @param {string} tool
 */
export function scrubCloudEnv(env, tool) {
  if (tool !== 'az' && tool !== 'terraform') return env
  for (const key of Object.keys(env)) {
    if (key.startsWith('AZURE_') || key.startsWith('ARM_')) delete env[key]
    if (tool === 'terraform' && key.startsWith('TF_CLI_ARGS')) delete env[key]
  }
  for (const key of AZURE_IDENTITY_ENV) delete env[key]
  if (tool === 'terraform') {
    for (const key of TERRAFORM_UNSAFE_ENV) delete env[key]
  }
  return env
}

/**
 * The shim's own directory (process.argv[1] is the shim script path).
 * @returns {string}
 */
function shimDir() {
  return path.resolve(path.dirname(process.argv[1] || ''))
}

/**
 * PATH with the shim dir removed. Used for children that shell out to a
 * shimmed tool themselves (terraform's azurerm runs `az account
 * get-access-token`, which must reach the REAL az, not the policy-gated shim).
 * @param {string|undefined} pathValue
 * @param {string} dir
 * @returns {string}
 */
export function pathWithoutDir(pathValue, dir) {
  return (pathValue || '')
    .split(path.delimiter)
    .filter((d) => d && path.resolve(d) !== dir)
    .join(path.delimiter)
}

/**
 * Drop any `--profile <name>` / `--profile=<name>` tokens from an `aws` argv.
 *
 * Inside a run the account is decided by the broker (the project's linked AWS
 * account), never by a CLI flag — creds arrive as injected access keys and
 * AWS_PROFILE is stripped. A stray `--profile foo` would make the real `aws`
 * look `foo` up in the sandbox config (which only holds `[default]`) and fail
 * with "The config profile (foo) could not be found". Silently ignoring the
 * flag lets the agent pass it without breaking.
 * @param {string[]} argv
 * @returns {{argv: string[], stripped: boolean}}
 */
export function stripAwsProfileArgs(argv) {
  const out = []
  let stripped = false
  let profile = null
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i]
    if (a === '--profile') {
      stripped = true
      if (i + 1 < argv.length) profile = argv[++i] // also drop the value token
      continue
    }
    if (a.startsWith('--profile=')) {
      stripped = true
      profile = a.slice('--profile='.length)
      continue
    }
    out.push(a)
  }
  return { argv: out, stripped, profile }
}

/**
 * Entry point for a shim. `tool` is 'gh', 'glab', 'aws', 'az', 'terraform' or 'wrangler'.
 * @param {string} tool
 */
export async function run(tool) {
  const sock = process.env.DEVDY_BROKER_SOCK
  const projectId = process.env.DEVDY_PROJECT_ID
  // GĐ7: the app-wide broker serves many runs from one socket; run_id tells it
  // which run's modal to route an `Ask` to. Absent → broker fail-closed denies
  // any `Ask` (reads/allows still work).
  const runId = process.env.DEVDY_RUN_ID || null
  const argv = process.argv.slice(2) // drop [node, shimPath]

  if (!sock || !projectId) {
    process.stderr.write(
      `devdy: broker not configured — ${tool} unavailable in this run\n`,
    )
    process.exit(EXIT_NOT_CONFIGURED)
  }

  const req = {
    project_id: projectId,
    tool,
    argv,
    host: null,
    run_id: runId,
  }
  if (tool === 'gh' || tool === 'glab') {
    // The command may pick one of the project's enabled accounts
    // (`DEVDY_GIT_ACCOUNT=work gh ...`); unset → the default account.
    req.account = gitAccountSelector(process.env)
  }
  if (tool === 'aws' || tool === 'terraform') {
    // The command may pick one of the project's enabled AWS accounts
    // (`DEVDY_AWS_ACCOUNT=prod aws ...`, or `aws --profile <label|profile>`).
    req.aws_account = cloudAccountSelector(process.env, 'DEVDY_AWS_ACCOUNT')
    if (tool === 'aws') {
      const profile = stripAwsProfileArgs(argv).profile
      if (profile && profile.trim()) req.aws_profile = profile.trim()
    }
  }
  if (tool === 'az' || tool === 'terraform') {
    // Likewise for Azure (`DEVDY_AZURE_ACCOUNT=prod az ...`).
    req.azure_account = cloudAccountSelector(process.env, 'DEVDY_AZURE_ACCOUNT')
  }
  /** @type {null | {spec: object, args: ReturnType<typeof wranglerArgs>, candidates: object, read: object}} */
  let wrangler = null
  if (tool === 'wrangler') {
    const args = wranglerArgs(argv)
    if (args.envFile) {
      // Devdy passes the (filtered) env file itself; the broker denies this too.
      process.stderr.write('devdy: wrangler — --env-file is managed by Devdy and cannot be passed (denied)\n')
      process.exit(EXIT_DENIED)
    }
    let spec
    try {
      spec = loadCloudflareEnvSpec()
    } catch {
      process.stderr.write('devdy: wrangler — cloudflare_wrangler_unsupported (bundled env list unreadable)\n')
      process.exit(EXIT_DENIED)
    }
    // `DEVDY_CLOUDFLARE_ACCOUNT=<label> wrangler ...` picks an enabled account.
    req.cloudflare_account = cloudAccountSelector(process.env, 'DEVDY_CLOUDFLARE_ACCOUNT')
    const cwd = path.resolve(process.cwd(), args.cwd || '.')
    const configFile = findWranglerConfig(cwd, args.config)
    // Guard only (broker upgrades Allow to Ask on mismatch); unreadable → omitted.
    const accountId = configAccountId(configFile, args.env)
    if (accountId) req.cf_config_account_id = accountId
    // Read the `.env*` files now so an unreadable one is reported in this same
    // request (broker denies `cloudflare_env_file_unreadable`); they are parsed
    // and filtered after the allow, with the dotenv the broker points to.
    const candidates = envFileCandidates({ cwd, env: args.env, configFile, devCommand: usesDevVars(args.positionals) })
    const read = readEnvFiles([...candidates.main, ...candidates.devVars.files])
    if (read.error) req.cf_env_file_error = true
    wrangler = { spec, args, candidates, read }
  }
  if (tool === 'glab') {
    // The host glab will talk to, so the broker only hands out a token of an
    // account on that host (several GitLab hosts may be enabled).
    req.host = glabTargetHost(argv, process.env, () => originRemoteUrl(process.cwd()))
  }
  // gh / glab: what the call would post (PR / MR / issue / comment titles and
  // bodies, `api` fields, body files, stdin) must not carry AI signatures; the
  // broker denies when any are found. stdin is read here and replayed to the
  // real binary.
  let stdinBuf = null
  if (tool === 'gh' || tool === 'glab') {
    req.ai_trace_hits = scanPostedText(tool, argv, (file) => {
      if (file === '-') {
        if (stdinBuf === null) stdinBuf = fs.readFileSync(0)
        return stdinBuf.toString('utf8')
      }
      return fs.readFileSync(path.resolve(process.cwd(), file), 'utf8')
    })
  }
  if (tool === 'terraform') {
    sweepStaleDirs()
    // Several AWS accounts: `DEVDY_AWS_ACCOUNTS='mgmt,chemico-log-admin=log'`.
    // A malformed value is refused here, without asking the broker.
    let accountsEnv
    try {
      accountsEnv = parseAwsAccountsEnv(process.env.DEVDY_AWS_ACCOUNTS)
    } catch (e) {
      process.stderr.write(`devdy: terraform — ${e instanceof AwsMultiError ? e.message : 'invalid DEVDY_AWS_ACCOUNTS'}\n`)
      process.exit(EXIT_DENIED)
    }
    // Code that runs outside Terraform (data.external, local-exec, data.http)
    // would execute with the linked credentials during plan/validate; the
    // broker asks the user when it is present. Config pointing at the local
    // AWS config (shared_*_file(s), -backend-config) asks too. Fail-closed on
    // scan errors.
    let scan
    try {
      scan = scanTerraformConfig(terraformWorkDir(argv, process.cwd()))
    } catch {
      scan = {
        external: { detected: true, hits: ['.:scan-error'] },
        localConfig: { detected: true, hits: ['.:scan-error'] },
        profiles: [],
      }
    }
    const backend = parseBackendConfigArgs(argv, process.cwd())
    req.tf_external_code = scan.external.detected
    req.tf_external_hits = scan.external.hits
    req.tf_aws_local_config = scan.localConfig.detected || backend.hits.length > 0
    req.tf_aws_local_config_hits = [...scan.localConfig.hits, ...backend.hits].slice(0, 5)
    const tfProfiles = [...new Set([...scan.profiles, ...backend.tfProfiles])].slice(0, 32)
    if (accountsEnv || tfProfiles.length > 0) {
      // The broker decides whether this really needs several accounts.
      req.aws_multi = true
      req.aws_accounts = accountsEnv ? accountsEnv.accounts : []
      req.aws_profile_aliases = accountsEnv ? accountsEnv.aliases : []
      req.aws_tf_profiles = tfProfiles
    }
  }

  let resp
  /** terraform only: closes the broker connection (revokes the grant). */
  let closeBroker = () => {}
  try {
    if (tool === 'terraform') {
      ;({ resp, close: closeBroker } = await askAndHold(sock, req))
    } else {
      resp = await ask(sock, req)
    }
  } catch {
    process.stderr.write(
      `devdy: broker unreachable — ${tool} denied (fail-closed)\n`,
    )
    process.exit(EXIT_BROKER_UNREACHABLE)
  }

  if (!resp || resp.decision !== 'allow') {
    closeBroker()
    const reason = (resp && resp.reason) || 'denied by policy'
    process.stderr.write(`devdy: ${tool} — ${reason}\n`)
    process.exit(EXIT_DENIED)
  }

  if (wrangler) return execWrangler(resp, argv, wrangler)
  if (tool === 'terraform') return execTerraform(resp, argv, { sock, projectId, closeBroker })

  const realBin = resolveReal(tool)
  if (!realBin) {
    process.stderr.write(
      `devdy: real ${tool} not found on PATH (install it to use this run)\n`,
    )
    process.exit(EXIT_REAL_NOT_FOUND)
  }

  // Credentials go ONLY into the child env. Never logged, never persisted.
  const childEnv = { ...process.env }
  let execArgv = argv
  const originalAwsConfigFile = childEnv.DEVDY_ORIGINAL_AWS_CONFIG_FILE
  const originalAwsCredentialsFile = childEnv.DEVDY_ORIGINAL_AWS_SHARED_CREDENTIALS_FILE
  delete childEnv.DEVDY_BROKER_SOCK
  delete childEnv.DEVDY_PROJECT_ID
  delete childEnv.DEVDY_RUN_ID
  delete childEnv.DEVDY_AWS_ACCOUNT
  delete childEnv.DEVDY_AWS_ACCOUNTS
  delete childEnv.DEVDY_AZURE_ACCOUNT
  delete childEnv.DEVDY_ORIGINAL_AWS_CONFIG_FILE
  delete childEnv.DEVDY_ORIGINAL_AWS_SHARED_CREDENTIALS_FILE

  const hasAzure = Boolean(resp.azure_config_dir)

  scrubCloudEnv(childEnv, tool)

  if (tool === 'az') {
    if (!hasAzure) {
      process.stderr.write(`devdy: ${tool} — credential unavailable\n`)
      process.exit(EXIT_DENIED)
    }
    // The account dir holds the Devdy-managed az session with the project's
    // default subscription; nothing else is needed.
    childEnv.AZURE_CONFIG_DIR = resp.azure_config_dir
  } else if (tool === 'aws') {
    // The broker already picked the account (a `--profile` naming an enabled
    // account selects it), and the sandbox config holds no profiles, so drop
    // the flag instead of letting `aws` fail on it.
    const sanitized = stripAwsProfileArgs(argv)
    if (sanitized.stripped && resp.aws_account_label) {
      process.stderr.write(
        `devdy: aws — using the project's AWS account "${resp.aws_account_label}" (--profile handled by Devdy)\n`,
      )
    }
    execArgv = sanitized.argv
    if (resp.aws_region) {
      childEnv.AWS_REGION = resp.aws_region
      childEnv.AWS_DEFAULT_REGION = resp.aws_region
    }
    if (resp.aws_access_key_id && resp.aws_secret_access_key) {
      childEnv.AWS_ACCESS_KEY_ID = resp.aws_access_key_id
      childEnv.AWS_SECRET_ACCESS_KEY = resp.aws_secret_access_key
      if (resp.aws_session_token) childEnv.AWS_SESSION_TOKEN = resp.aws_session_token
      else delete childEnv.AWS_SESSION_TOKEN
      delete childEnv.AWS_PROFILE
      delete childEnv.AWS_DEFAULT_PROFILE
    } else if (resp.aws_profile) {
      childEnv.AWS_PROFILE = resp.aws_profile
      if (originalAwsConfigFile) childEnv.AWS_CONFIG_FILE = originalAwsConfigFile
      else delete childEnv.AWS_CONFIG_FILE
      if (originalAwsCredentialsFile) childEnv.AWS_SHARED_CREDENTIALS_FILE = originalAwsCredentialsFile
      else delete childEnv.AWS_SHARED_CREDENTIALS_FILE
      delete childEnv.AWS_SDK_LOAD_CONFIG
      delete childEnv.AWS_ACCESS_KEY_ID
      delete childEnv.AWS_SECRET_ACCESS_KEY
      delete childEnv.AWS_SESSION_TOKEN
    } else {
      process.stderr.write(`devdy: ${tool} — credential unavailable\n`)
      process.exit(EXIT_DENIED)
    }
  } else if (resp.token) {
    if (tool === 'gh') {
      childEnv.GH_TOKEN = resp.token
    } else {
      childEnv.GITLAB_TOKEN = resp.token
      // Pin glab to the token's own host: it must never send it elsewhere.
      if (resp.host) {
        childEnv.GITLAB_HOST = resp.host
        delete childEnv.GL_HOST
      }
    }
  }

  // az: tee stderr so an Azure "MFA required" rejection can be explained —
  // the real CLI's advice (`az logout`/`az login`) does not apply inside a
  // run, whose login lives in Devdy's managed account dir.
  const watchMfa = hasAzure && tool === 'az'
  const child = spawn(realBin, execArgv, {
    stdio: watchMfa
      ? ['inherit', 'inherit', 'pipe']
      : stdinBuf !== null
        ? ['pipe', 'inherit', 'inherit']
        : 'inherit',
    env: childEnv,
  })
  if (stdinBuf !== null) {
    child.stdin.on('error', () => {})
    child.stdin.end(stdinBuf)
  }
  forwardTermination(child)
  let mfaRequired = false
  if (watchMfa) {
    let tail = ''
    child.stderr.on('data', (chunk) => {
      process.stderr.write(chunk)
      // Keep a short rolling tail so a marker split across chunks still matches.
      tail = (tail + chunk.toString('utf8')).slice(-4096)
      if (!mfaRequired && azureMfaRequired(tail)) mfaRequired = true
    })
  }
  child.on('error', () => {
    process.stderr.write(`devdy: failed to exec ${tool}\n`)
    process.exit(EXIT_EXEC_FAILED)
  })
  // 'close' (not 'exit') so the piped stderr is fully drained first.
  child.on('close', (code, signal) => {
    if (mfaRequired) process.stderr.write(AZURE_MFA_HINT)
    exitLikeChild(code, signal)
  })
}

/** Printable, bounded form of a broker-provided line. */
function printable(s, max = 300) {
  return String(s).replace(/[\u0000-\u001f\u007f]/g, ' ').slice(0, max)
}

/**
 * Run the real terraform after an allow. The child always reads an AWS config
 * the shim wrote into a fresh 0700 temp dir (never ~/.aws, never a path from
 * the env):
 *   - several accounts (`resp.aws_multi`): one profile per account/name, each
 *     using the devdy-aws-cred.mjs `credential_process` helper with the
 *     broker grant (session.json); no key in the env;
 *   - one account: `[default] region` + the injected keys, as before;
 *   - no AWS (Azure-only project): `[default]` only.
 * The broker connection stays open until the child is gone (then the grant
 * is revoked) and the temp dir is removed before exiting.
 */
function execTerraform(resp, argv, { sock, projectId, closeBroker }) {
  const deny = (msg) => {
    closeBroker()
    process.stderr.write(`devdy: terraform — ${msg}\n`)
    process.exit(EXIT_DENIED)
  }
  const realBin = resolveReal('terraform')
  if (!realBin) {
    closeBroker()
    process.stderr.write('devdy: real terraform not found on PATH (install it to use this run)\n')
    process.exit(EXIT_REAL_NOT_FOUND)
  }
  const multi = resp.aws_multi || null
  if (multi && !awsMultiValid(multi)) deny('aws_multi_response: incomplete multi-account response (denied)')
  const hasKeys = Boolean(resp.aws_access_key_id && resp.aws_secret_access_key)
  const hasAws = Boolean(multi) || hasKeys
  const hasAzure = Boolean(resp.azure_config_dir)
  if (!hasAws && !hasAzure) deny('credential unavailable')

  const helper = path.join(shimDir(), 'devdy-aws-cred.mjs')
  const configFor = (dir) =>
    multi
      ? buildAwsConfigIni({
          node: process.execPath,
          helper,
          dir,
          accounts: multi.accounts,
          defaultIndex: multi.default_index,
          profiles: multi.profiles,
        })
      : singleConfigIni(hasKeys ? resp.aws_region : null)
  // Validate every value (names, regions, node/helper paths) before touching
  // the disk: a bad one means nothing is written.
  try {
    configFor(os.tmpdir())
  } catch (e) {
    deny(e instanceof AwsMultiError ? e.message : 'invalid AWS config (denied)')
  }

  let tmp
  try {
    tmp = makeTempAwsDir()
    const config = configFor(tmp.dir)
    if (multi) tmp.write('session.json', JSON.stringify({ sock, grant: multi.grant, project_id: projectId }))
    tmp.write('config', config)
    tmp.write('credentials', '')
  } catch (e) {
    if (tmp) tmp.cleanup()
    deny(e instanceof AwsMultiError ? e.message : 'could not prepare the AWS config (denied)')
  }
  let cleaned = false
  const cleanup = () => {
    if (cleaned) return
    cleaned = true
    closeBroker()
    tmp.cleanup()
  }
  process.on('exit', cleanup)

  let childEnv = { ...process.env }
  for (const k of ['DEVDY_BROKER_SOCK', 'DEVDY_PROJECT_ID', 'DEVDY_RUN_ID', 'DEVDY_AWS_ACCOUNT', 'DEVDY_AWS_ACCOUNTS', 'DEVDY_AZURE_ACCOUNT']) {
    delete childEnv[k]
  }
  // The sidecar's AZURE_CONFIG_DIR is Devdy's empty sandbox; keep it for a
  // child without a linked Azure account so azurerm never falls back to ~/.azure.
  const sandboxAzureConfigDir = childEnv.AZURE_CONFIG_DIR
  scrubCloudEnv(childEnv, 'terraform')
  childEnv = awsChildEnv(childEnv, {
    dir: tmp.dir,
    multi: Boolean(multi),
    sandboxRegion: multi ? multi.sandbox_region : null,
    single: hasKeys ? resp : null,
  })
  if (hasAzure) {
    // azurerm (and the azurerm state backend) authenticate via Azure CLI:
    // they run `az account get-access-token` against this config dir.
    childEnv.AZURE_CONFIG_DIR = resp.azure_config_dir
    if (resp.azure_tenant_id) childEnv.ARM_TENANT_ID = resp.azure_tenant_id
    if (resp.azure_subscription_id) childEnv.ARM_SUBSCRIPTION_ID = resp.azure_subscription_id
  } else if (sandboxAzureConfigDir) {
    childEnv.AZURE_CONFIG_DIR = sandboxAzureConfigDir
  }
  // Drop the shim dir from the child's PATH: azurerm shells out to `az
  // account get-access-token`, which via the az shim would fail (broker env is
  // stripped from this child, and policy denies get-access-token).
  childEnv.PATH = pathWithoutDir(childEnv.PATH, shimDir())

  const unmatched = ((multi ? multi.unmatched_profiles : resp.aws_unmatched_profiles) || []).filter(validProfileName)
  if (unmatched.length) {
    process.stderr.write(
      `devdy: terraform — AWS profile(s) ${unmatched.map((p) => `"${p}"`).join(', ')} match no Devdy AWS account of this project; ` +
        "map them with DEVDY_AWS_ACCOUNTS='<default-label>,<profile>=<label>'\n",
    )
  }
  const warnings = (multi && Array.isArray(multi.warnings) ? multi.warnings : []).map((w) => printable(w))
  if (warnings.length) process.stderr.write(`devdy: terraform — ${warnings.join('; ')}\n`)
  const defaultLabel = multi ? multi.accounts[multi.default_index].label : resp.aws_account_label || null

  // Tee stderr when it is not a terminal (agent runs) to explain a missing
  // AWS profile, and for azurerm's MFA rejection. A terminal keeps its TTY.
  const watchStderr = hasAzure || !process.stderr.isTTY
  const child = spawn(realBin, argv, {
    stdio: watchStderr ? ['inherit', 'inherit', 'pipe'] : 'inherit',
    env: childEnv,
  })
  forwardTermination(child, { forward: false })
  let mfaRequired = false
  let missingProfile = null
  if (watchStderr) {
    let tail = ''
    child.stderr.on('data', (chunk) => {
      process.stderr.write(chunk)
      // Keep a short rolling tail so a marker split across chunks still matches.
      tail = (tail + chunk.toString('utf8')).slice(-4096)
      if (hasAzure && !mfaRequired && azureMfaRequired(tail)) mfaRequired = true
      if (!missingProfile) missingProfile = missingProfileFromStderr(tail)
    })
  }
  child.on('error', () => {
    cleanup()
    process.stderr.write('devdy: failed to exec terraform\n')
    process.exit(EXIT_EXEC_FAILED)
  })
  // 'close' (not 'exit') so the piped stderr is fully drained first.
  child.on('close', (code, signal) => {
    if (mfaRequired) process.stderr.write(AZURE_MFA_HINT)
    if (missingProfile) process.stderr.write(missingProfileHint(missingProfile, defaultLabel))
    cleanup()
    exitLikeChild(code, signal)
  })
}

/**
 * Run the Devdy-managed wrangler after an allow: node + entry from the broker
 * (never PATH), stripped/pinned env, filtered `--env-file`; the temp env file
 * is removed once the child is gone (also when the shim is signalled).
 */
function execWrangler(resp, argv, { spec, args, candidates, read }) {
  if (!wranglerResponseValid(resp)) {
    process.stderr.write('devdy: wrangler — cloudflare_wrangler_unsupported (managed wrangler unavailable)\n')
    process.exit(EXIT_DENIED)
  }
  const baseEnv = { ...process.env }
  for (const k of ['DEVDY_BROKER_SOCK', 'DEVDY_PROJECT_ID', 'DEVDY_RUN_ID', 'DEVDY_CLOUDFLARE_ACCOUNT', 'DEVDY_AWS_ACCOUNT', 'DEVDY_AWS_ACCOUNTS', 'DEVDY_AZURE_ACCOUNT', 'DEVDY_ORIGINAL_AWS_CONFIG_FILE', 'DEVDY_ORIGINAL_AWS_SHARED_CREDENTIALS_FILE']) {
    delete baseEnv[k]
  }
  let content
  let childEnv
  try {
    const { parse, expand } = loadDotenvModules(resp)
    // `env` = the stripped/pinned env plus, for dev commands with a separate
    // dev-vars source, the expanded cwd `.env*` values (see buildFilteredEnv).
    ;({ content, env: childEnv } = buildFilteredEnv({ read, candidates, parse, expand, childEnv: wranglerChildEnv(baseEnv, resp, spec), spec }))
  } catch (e) {
    const code = e instanceof EnvFileError ? 'cloudflare_env_file_unreadable' : 'cloudflare_wrangler_unsupported'
    process.stderr.write(`devdy: wrangler — ${code}\n`)
    process.exit(EXIT_DENIED)
  }
  let tmp
  try {
    tmp = writeTempEnvFile(content)
  } catch {
    process.stderr.write('devdy: wrangler — could not prepare the env file (denied)\n')
    process.exit(EXIT_DENIED)
  }
  process.on('exit', tmp.cleanup)

  const child = spawn(resp.wrangler_node, [resp.wrangler_entry, ...withEnvFile(argv, tmp.file, args.dashDash)], {
    stdio: 'inherit',
    env: childEnv,
  })
  forwardTermination(child)
  child.on('error', () => {
    tmp.cleanup()
    process.stderr.write('devdy: failed to exec wrangler\n')
    process.exit(EXIT_EXEC_FAILED)
  })
  child.on('close', (code, signal) => {
    tmp.cleanup()
    exitLikeChild(code, signal)
  })
}

const TERMINATION_SIGNALS = ['SIGINT', 'SIGTERM', 'SIGHUP']
export const FORWARD_DELAY_MS = 1000

/**
 * Keep the shim alive on SIGINT/SIGTERM/SIGHUP until the real binary exits,
 * and pass the signal on only when it was aimed at the shim alone. The child
 * shares the shim's process group, so a group/tree kill (Ctrl-C, a run being
 * stopped) already reaches it: forwarding at once would deliver a second copy,
 * which terraform takes as "exit now" (stale state lock, half-applied plan).
 * So forward only if the child is still running after FORWARD_DELAY_MS, and
 * never when `forward` is false (terraform).
 * @param {import('node:child_process').ChildProcess} child
 * @param {{forward?: boolean, delayMs?: number}} [opts]
 */
export function forwardTermination(child, { forward = true, delayMs = FORWARD_DELAY_MS } = {}) {
  for (const sig of TERMINATION_SIGNALS) {
    process.on(sig, () => {
      if (!forward) return
      setTimeout(() => {
        if (child.exitCode === null && child.signalCode === null) child.kill(sig)
      }, delayMs).unref()
    })
  }
}

/**
 * Exit the way the real binary did: its exit code, or — when a signal killed
 * it — die by that same signal (so callers see 130/143, not a plain 1).
 * @param {number|null} code
 * @param {NodeJS.Signals|null} signal
 */
export function exitLikeChild(code, signal) {
  if (!signal) process.exit(code ?? 1)
  process.removeAllListeners(signal)
  try {
    process.kill(process.pid, signal)
  } catch {
    // fall through to the conventional 128+n
  }
  // Ignored/unsupported signal: exit with the shell's convention instead.
  setTimeout(() => process.exit(128 + (osConstants.signals[signal] || 0)), 100)
}

/**
 * The account a command picked via DEVDY_GIT_ACCOUNT (label, username or id of
 * an enabled account), or null for the default. Pure.
 * @param {Record<string, string|undefined>} env
 * @returns {string|null}
 */
export function gitAccountSelector(env) {
  const v = (env.DEVDY_GIT_ACCOUNT || '').trim()
  return v === '' ? null : v
}

/**
 * The cloud account a command picked via `envName` (DEVDY_AWS_ACCOUNT /
 * DEVDY_AZURE_ACCOUNT), or null for the default. Pure.
 * @param {Record<string, string|undefined>} env
 * @param {string} envName
 * @returns {string|null}
 */
export function cloudAccountSelector(env, envName) {
  const v = (env[envName] || '').trim()
  return v === '' ? null : v
}

/**
 * Host of a git remote URL: `scheme://[user@]host[:port]/...` or scp-like
 * `[user@]host:path`. Lowercased; null when it is neither. Pure.
 * @param {string|null|undefined} url
 * @returns {string|null}
 */
export function remoteHost(url) {
  const u = String(url || '').trim()
  if (!u) return null
  const scheme = /^[a-z][a-z0-9+.-]*:\/\/(?:[^@/]*@)?(\[[^\]]+\]|[^/:?#]+)/i.exec(u)
  if (scheme) return scheme[1].toLowerCase()
  const scp = /^(?:[^@/:]+@)?([^/:]+):(?!\/\/)/.exec(u)
  // A one-letter "host" is a Windows drive (`C:\\path`), not a remote.
  if (scp && scp[1].length > 1) return scp[1].toLowerCase()
  return null
}

/**
 * The GitLab host a glab call targets: a URL given to -R/--repo, else
 * GITLAB_HOST / GL_HOST, else the host of the cwd's `origin` remote (resolved
 * lazily). Null when unknown (the broker then picks among all enabled
 * accounts). Pure apart from `origin()`.
 * @param {string[]} argv
 * @param {Record<string, string|undefined>} env
 * @param {() => string|null} origin
 * @returns {string|null}
 */
export function glabTargetHost(argv, env, origin) {
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i]
    let v = null
    if (a === '-R' || a === '--repo') v = argv[i + 1]
    else if (a.startsWith('--repo=')) v = a.slice('--repo='.length)
    else if (a.startsWith('-R') && a.length > 2) v = a.slice(2)
    if (v && (v.includes('://') || /^[^/]*@/.test(v))) {
      const h = remoteHost(v)
      if (h) return h
    }
  }
  const fromEnv = remoteHost(env.GITLAB_HOST) || remoteHost(env.GL_HOST) ||
    (env.GITLAB_HOST || env.GL_HOST || '').trim().toLowerCase() || null
  if (fromEnv) return fromEnv
  return remoteHost(origin())
}

/** URL of the `origin` remote of `cwd`'s repo, or null. */
function originRemoteUrl(cwd) {
  try {
    return execFileSync('git', ['-C', cwd, 'remote', 'get-url', 'origin'], {
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'ignore'],
      timeout: 3000,
    }).trim() || null
  } catch {
    return null
  }
}

export const AZURE_MFA_HINT =
  'devdy: az — Azure requires multi-factor authentication (MFA) for this operation, ' +
  'but the linked Azure account session was signed in without MFA. Do NOT run ' +
  '`az logout`/`az login` here: ask the user to open Devdy → Settings → Azure and ' +
  'click "Sign in" on the linked account (it now forces MFA), then retry.\n'

/**
 * Does Azure CLI / azurerm stderr say the token lacks MFA? AADSTS50076 /
 * AADSTS50079 come from Entra ID; RequestDisallowedByAzure is ARM's mandatory
 * MFA enforcement for create/update/delete.
 * @param {string} text
 */
export function azureMfaRequired(text) {
  return (
    /AADSTS5007[69]\b/.test(text) ||
    (/RequestDisallowedByAzure/.test(text) && /\bMFA\b/.test(text))
  )
}
