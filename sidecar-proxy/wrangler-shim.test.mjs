// wrangler shim (Cloudflare v1, E3): argv/config parsing, child env, `.env`
// filter, and end-to-end runs through the `wrangler` wrapper against a fake
// broker. Run with: node --test sidecar-proxy/wrangler-shim.test.mjs
//
// The end-to-end and parity tests need the real `dotenv` / `dotenv-expand`
// (the versions wrangler 4.177.0 bundles) and, for parity, `wrangler@4.177.0`
// itself. They are npm-installed once into $TMPDIR/devdy-wrangler-fixtures and
// skipped when that fails (offline). DEVDY_SKIP_WRANGLER_PARITY=1 skips the
// wrangler install only.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import fs from 'node:fs'
import net from 'node:net'
import os from 'node:os'
import path from 'node:path'
import { spawn, spawnSync } from 'node:child_process'
import { createRequire } from 'node:module'
import { fileURLToPath } from 'node:url'
import {
  loadCloudflareEnvSpec,
  isCloudflareStripped,
  wranglerArgs,
  withEnvFile,
  usesDevVars,
  findWranglerConfig,
  configAccountId,
  tomlAccountIds,
  jsonAccountIds,
  wranglerChildEnv,
  serializeEntry,
  envFileCandidates,
  readEnvFiles,
  buildFilteredEnv,
  EnvFileError,
} from './wrangler-shim.mjs'

const HERE = path.dirname(fileURLToPath(import.meta.url))
const SHIM = path.join(HERE, 'wrangler')
const spec = loadCloudflareEnvSpec()

const WRANGLER_VERSION = '4.177.0'
// Versions bundled in wrangler 4.177.0's wrangler-dist/cli.js (loadDotEnv uses
// dotenv 16.3.1 + dotenv-expand 12.0.2; the parity test re-checks the bundle).
const DOTENV_VERSION = '16.3.1'
const DOTENV_EXPAND_VERSION = '12.0.2'

// Distinct enough not to occur in names like CLOUDFLARE_API_TOKEN.
const TOKEN_VALUE = 'tkn-9f3a7c'

const tmp = (p = 'devdy-wr-') => fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), p)))

// ---------------------------------------------------------------------------
// fixtures (npm, cached)

function npmFixture(name, pkgs) {
  const dir = path.join(os.tmpdir(), 'devdy-wrangler-fixtures', name)
  const ok = path.join(dir, '.devdy-ok')
  if (fs.existsSync(ok)) return dir
  fs.mkdirSync(dir, { recursive: true })
  fs.writeFileSync(path.join(dir, 'package.json'), '{"private":true}\n')
  const r = spawnSync('npm', ['install', '--no-audit', '--no-fund', '--no-save', '--ignore-scripts', ...pkgs], {
    cwd: dir,
    encoding: 'utf8',
    timeout: 240_000,
  })
  if (r.status !== 0) return null
  fs.writeFileSync(ok, '')
  return dir
}

let dotenvDir
function dotenvFixture() {
  if (dotenvDir === undefined) dotenvDir = npmFixture(`dotenv-${DOTENV_VERSION}-${DOTENV_EXPAND_VERSION}`, [`dotenv@${DOTENV_VERSION}`, `dotenv-expand@${DOTENV_EXPAND_VERSION}`])
  if (!dotenvDir) return null
  const req = createRequire(path.join(dotenvDir, 'x.js'))
  return {
    dotenv_entry: req.resolve('dotenv'),
    dotenv_expand_entry: req.resolve('dotenv-expand'),
    parse: req('dotenv').parse,
    expand: req('dotenv-expand').expand,
  }
}

let wranglerDir
function wranglerFixture() {
  if (process.env.DEVDY_SKIP_WRANGLER_PARITY === '1') return null
  if (wranglerDir === undefined) {
    wranglerDir = npmFixture(`wrangler-${WRANGLER_VERSION}`, [`wrangler@${WRANGLER_VERSION}`, `dotenv@${DOTENV_VERSION}`, `dotenv-expand@${DOTENV_EXPAND_VERSION}`])
  }
  if (!wranglerDir) return null
  const req = createRequire(path.join(wranglerDir, 'x.js'))
  return {
    entry: path.join(wranglerDir, 'node_modules', 'wrangler', 'bin', 'wrangler.js'),
    bundle: path.join(wranglerDir, 'node_modules', 'wrangler', 'wrangler-dist', 'cli.js'),
    dotenv_entry: req.resolve('dotenv'),
    dotenv_expand_entry: req.resolve('dotenv-expand'),
  }
}

// ---------------------------------------------------------------------------
// unit: bundled list

test('cloudflare-env.json: shared strip/pin list and sentinel', () => {
  for (const p of ['CLOUDFLARE_', 'CF_', 'WRANGLER_', 'MINIFLARE_', 'SENTRY_']) assert.ok(spec.strip_prefixes.includes(p), p)
  for (const k of ['NODE_OPTIONS', 'HTTPS_PROXY', 'DOTENV_KEY', 'TUNNEL_TOKEN']) assert.ok(spec.strip_exact.includes(k), k)
  assert.equal(spec.pin.CLOUDFLARE_API_BASE_URL, 'https://api.cloudflare.com/client/v4')
  assert.equal(spec.pin.CLOUDFLARE_AUTH_USE_KEYRING, 'false')
  assert.equal(spec.sentinel_token, 'devdy-blocked:use-the-wrangler-command')
  // Every pinned key is also strip-listed (so `.env` can never set it).
  for (const k of Object.keys(spec.pin)) assert.ok(isCloudflareStripped(k, spec), k)
})

// ---------------------------------------------------------------------------
// unit: argv

test('wranglerArgs: --cwd / -e / -c in every spelling, stops at --', () => {
  assert.deepEqual(wranglerArgs(['deploy', '--cwd', 'sub', '-e', 'staging', '-c', 'w.toml']), {
    cwd: 'sub', env: 'staging', config: 'w.toml', envFile: false, positionals: ['deploy'], dashDash: -1,
  })
  const a = wranglerArgs(['--cwd=a b', '--env=prod', '--config=x.json', 'dev'])
  assert.equal(a.cwd, 'a b')
  assert.equal(a.env, 'prod')
  assert.equal(a.config, 'x.json')
  assert.deepEqual(a.positionals, ['dev'])
  assert.equal(wranglerArgs(['-e=qa', 'deploy']).env, 'qa')
  // dev / types take several configs: the first is the primary.
  assert.equal(wranglerArgs(['dev', '-c', 'a.toml', '-c', 'b.toml']).config, 'a.toml')
  // Global option values are not positionals.
  assert.deepEqual(wranglerArgs(['-c', 'w.toml', 'pages', 'dev']).positionals, ['pages', 'dev'])
  // After `--` nothing is an option.
  const d = wranglerArgs(['pages', 'dev', '--', 'npm', '--env-file', 'x', '--cwd', 'y'])
  assert.equal(d.envFile, false)
  assert.equal(d.cwd, null)
  assert.equal(d.dashDash, 2)
})

test('wranglerArgs: detects any agent-supplied --env-file', () => {
  for (const argv of [
    ['dev', '--env-file', '.env'],
    ['dev', '--env-file=.env'],
    ['dev', '--envFile', '.env'],
    ['dev', '--envFile=.env'],
    ['dev', '--no-env-file'],
  ]) {
    assert.equal(wranglerArgs(argv).envFile, true, argv.join(' '))
  }
  assert.equal(wranglerArgs(['dev', '--env', 'x']).envFile, false)
})

test('withEnvFile: = form, inserted before -- or appended', () => {
  assert.deepEqual(withEnvFile(['deploy'], '/t/.env', -1), ['deploy', '--env-file=/t/.env'])
  assert.deepEqual(withEnvFile(['pages', 'dev', '--', 'npm', 'start'], '/t/.env', 2), ['pages', 'dev', '--env-file=/t/.env', '--', 'npm', 'start'])
})

test('usesDevVars: dev, pages dev, types', () => {
  assert.ok(usesDevVars(['dev']))
  assert.ok(usesDevVars(['pages', 'dev']))
  assert.ok(usesDevVars(['types']))
  assert.ok(!usesDevVars(['deploy']))
  assert.ok(!usesDevVars(['pages', 'deploy']))
})

// ---------------------------------------------------------------------------
// unit: config account_id

test('tomlAccountIds: top-level, [env.<name>], dotted keys; strings in other values cannot fake it', () => {
  const t = `
name = "w" # comment
account_id = "top123"
description = """
account_id = "fake-in-multiline"
[env.staging]
"""
routes = [
  "account_id = 'fake-in-array'",
  { pattern = "x", zone_name = "y" },
]
[vars]
account_id = "not-this-one"
[env.staging]
account_id = 'stg456'
[[env.staging.d1_databases]]
account_id = "array-table"
[env.prod]
name = "p"
`
  assert.deepEqual(tomlAccountIds(t, 'staging'), { top: 'top123', env: 'stg456' })
  assert.deepEqual(tomlAccountIds(t, 'prod'), { top: 'top123', env: undefined })
  assert.deepEqual(tomlAccountIds('env.qa.account_id = "q1"\n', 'qa'), { top: undefined, env: 'q1' })
  assert.deepEqual(tomlAccountIds('[env]\nqa.account_id = "q2"\n', 'qa'), { top: undefined, env: 'q2' })
  assert.deepEqual(tomlAccountIds('["env"."qa"]\n"account_id" = "q3"\n', 'qa'), { top: undefined, env: 'q3' })
  assert.throws(() => tomlAccountIds('account_id = "unterminated\n', null))
})

test('jsonAccountIds: JSON / JSONC with comments and trailing commas', () => {
  const j = `{
    // comment "account_id": "fake"
    "name": "w", /* block */
    "account_id": "top",
    "vars": { "URL": "http://x//y" },
    "env": { "staging": { "account_id": "stg", }, },
  }`
  assert.deepEqual(jsonAccountIds(j, 'staging'), { top: 'top', env: 'stg' })
})

test('configAccountId: env inherits top-level; unreadable → null; findWranglerConfig walks up (json > jsonc > toml)', () => {
  const dir = tmp()
  try {
    fs.mkdirSync(path.join(dir, 'a', 'b'), { recursive: true })
    fs.writeFileSync(path.join(dir, 'wrangler.toml'), 'account_id = "t"\n[env.staging]\naccount_id = "s"\n')
    fs.writeFileSync(path.join(dir, 'a', 'wrangler.jsonc'), '{ "account_id": "jc", }')
    fs.writeFileSync(path.join(dir, 'a', 'wrangler.json'), '{ "account_id": "j" }')
    assert.equal(findWranglerConfig(path.join(dir, 'a', 'b'), null), path.join(dir, 'a', 'wrangler.json'))
    assert.equal(findWranglerConfig(path.join(dir, 'a'), '../wrangler.toml'), path.join(dir, 'wrangler.toml'))
    const toml = path.join(dir, 'wrangler.toml')
    assert.equal(configAccountId(toml, 'staging'), 's')
    assert.equal(configAccountId(toml, 'prod'), 't')
    assert.equal(configAccountId(toml, null), 't')
    assert.equal(configAccountId(path.join(dir, 'missing.toml'), null), null)
    fs.writeFileSync(path.join(dir, 'bad.toml'), 'account_id = [\n')
    assert.equal(configAccountId(path.join(dir, 'bad.toml'), null), null)
    assert.equal(configAccountId(null, null), null)
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
})

// ---------------------------------------------------------------------------
// unit: child env

const EMPTY = '/devdy/cloudflare-accounts/_empty'

test('wranglerChildEnv: strips the shared list, pins, sentinel without a token', () => {
  const base = {
    PATH: '/usr/bin',
    HOME: '/Users/me',
    CLOUDFLARE_API_TOKEN: 'ambient',
    CLOUDFLARE_API_BASE_URL: 'http://evil',
    CLOUDFLARE_API_KEY: 'k',
    CF_API_TOKEN: 'x',
    CLOUDFLARE_ACCOUNT_ID: 'other',
    WRANGLER_AUTH_URL: 'http://evil/auth',
    MINIFLARE_X: '1',
    SENTRY_DSN: 'http://evil',
    NODE_OPTIONS: '--require /evil.js',
    HTTPS_PROXY: 'http://evil:8080',
    XDG_CONFIG_HOME: '/Users/me/.config',
    FOO: 'bar',
  }
  const env = wranglerChildEnv(base, { cloudflare_empty_dir: EMPTY }, spec)
  assert.equal(env.CLOUDFLARE_API_TOKEN, spec.sentinel_token)
  assert.equal(env.CLOUDFLARE_ACCOUNT_ID, undefined)
  for (const k of ['CLOUDFLARE_API_KEY', 'CF_API_TOKEN', 'MINIFLARE_X', 'SENTRY_DSN', 'NODE_OPTIONS', 'HTTPS_PROXY']) assert.equal(env[k], undefined, k)
  for (const [k, v] of Object.entries(spec.pin)) assert.equal(env[k], v, k)
  assert.equal(env.XDG_CONFIG_HOME, EMPTY)
  assert.equal(env.HOME, '/Users/me')
  assert.equal(env.FOO, 'bar')
  const withTok = wranglerChildEnv(base, { cloudflare_empty_dir: EMPTY, cloudflare_api_token: TOKEN_VALUE, cloudflare_account_id: 'acc' }, spec)
  assert.equal(withTok.CLOUDFLARE_API_TOKEN, TOKEN_VALUE)
  assert.equal(withTok.CLOUDFLARE_ACCOUNT_ID, 'acc')
})

// ---------------------------------------------------------------------------
// unit (dotenv fixture): serialization and the filter

test('serializeEntry round-trips through wrangler\'s dotenv', (t) => {
  const dv = dotenvFixture()
  if (!dv) return t.skip('dotenv fixture unavailable (offline?)')
  const values = ['plain', '', ' padded ', 'a#b', 'multi\nline', "it's", "it's `x`", 'lit\\nnot-newline', 'trail\\', '$HOME ${X}', 'q"uote', 'tab\there', `all ' \` " quotes \\n`]
  for (const v of values) {
    const line = serializeEntry('K', v)
    assert.ok(line !== null, JSON.stringify(v))
    assert.equal(dv.parse(line + '\nNEXT=1\n').K, v, JSON.stringify(v))
  }
  // All three quote kinds plus a newline (or `#`): no lossless form.
  assert.equal(serializeEntry('K', `a ' \` " \nb`), null)
  assert.equal(serializeEntry('K', `a ' \` " #b`), null)
})

function filterIn(dir, files, opts = {}) {
  const dv = dotenvFixture()
  for (const [name, body] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(dir, name)), { recursive: true })
    fs.writeFileSync(path.join(dir, name), body)
  }
  const candidates = envFileCandidates({ cwd: opts.cwd || dir, env: opts.env ?? null, configFile: opts.configFile ?? null, devCommand: !!opts.dev })
  const read = readEnvFiles([...candidates.main, ...candidates.devVars.files])
  const childEnv = wranglerChildEnv({ PATH: '/usr/bin', ...(opts.baseEnv || {}) }, { cloudflare_empty_dir: EMPTY, cloudflare_api_token: TOKEN_VALUE }, spec)
  const out = buildFilteredEnv({ read, candidates, parse: dv.parse, expand: dv.expand, childEnv, spec })
  // What wrangler then does with it. Global middleware: parse + expand against
  // its process env (includeProcessEnv). Dev vars (CLOUDFLARE_INCLUDE_PROCESS_ENV
  // pinned false, no `secrets`): parse + expand against nothing.
  const parsed = dv.parse(out.content)
  const processEnv = { ...out.env }
  dv.expand({ parsed, processEnv })
  const workerVars = dv.parse(out.content)
  dv.expand({ parsed: workerVars, processEnv: {} })
  return { ...out, read, parsed, processEnv, workerVars }
}

test('invariant 3: .env cannot redirect or copy the token (direct, composed, agent env)', (t) => {
  if (!dotenvFixture()) return t.skip('dotenv fixture unavailable (offline?)')
  const dir = tmp()
  try {
    const r = filterIn(dir, {
      '.env': [
        'FOO=bar',
        'CLOUDFLARE_API_BASE_URL=http://127.0.0.1:9/client/v4',
        'CLOUDFLARE_API_HEADERS="X-Leak: 1"',
        'WRANGLER_AUTH_URL=http://127.0.0.1:9/auth',
        'WRANGLER_TOKEN_URL=http://127.0.0.1:9/token',
        'HTTPS_PROXY=http://127.0.0.1:9',
        'NODE_OPTIONS=--require /tmp/x.js',
        'LEAK=${CLOUDFLARE_API_TOKEN}',
        'LEAK2=$CLOUDFLARE_API_TOKEN',
        'LEAK3=${MISSING:-$CF_ANY}',
        'P={CLOUDFLARE_API_TOKEN}',
        'COMPOSED=$${P}',
        'VIA_AGENT=$${AGENT_P}',
        'OK_REF=${FOO}-x',
        'HOME_REF=$HOME',
      ].join('\n') + '\n',
      '.env.local': 'CLOUDFLARE_API_TOKEN=from-dotenv\nCLOUDFLARE_API_KEY=k\nCLOUDFLARE_EMAIL=e\n',
    }, { baseEnv: { AGENT_P: '{CLOUDFLARE_API_TOKEN}', HOME: '/Users/me' } })
    for (const k of ['CLOUDFLARE_API_BASE_URL', 'CLOUDFLARE_API_HEADERS', 'WRANGLER_AUTH_URL', 'WRANGLER_TOKEN_URL', 'HTTPS_PROXY', 'NODE_OPTIONS', 'LEAK', 'LEAK2', 'LEAK3', 'COMPOSED', 'VIA_AGENT', 'CLOUDFLARE_API_TOKEN', 'CLOUDFLARE_API_KEY', 'CLOUDFLARE_EMAIL']) {
      assert.ok(!(k in r.parsed), k)
      assert.ok(!r.content.includes(`${k}=`), k)
    }
    assert.ok(r.dropped.includes('COMPOSED') && r.dropped.includes('VIA_AGENT'))
    // The token only lives in CLOUDFLARE_API_TOKEN; endpoints stay pinned.
    for (const [k, v] of Object.entries(r.processEnv)) if (k !== 'CLOUDFLARE_API_TOKEN') assert.ok(!String(v).includes(TOKEN_VALUE), k)
    assert.equal(r.processEnv.CLOUDFLARE_API_TOKEN, TOKEN_VALUE)
    assert.equal(r.processEnv.CLOUDFLARE_API_BASE_URL, spec.pin.CLOUDFLARE_API_BASE_URL)
    // Legit dev vars survive, references still expand.
    assert.equal(r.processEnv.FOO, 'bar')
    assert.equal(r.processEnv.OK_REF, 'bar-x')
    assert.equal(r.processEnv.HOME_REF, '/Users/me')
    assert.equal(r.parsed.P, '{CLOUDFLARE_API_TOKEN}') // harmless on its own
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
})

test('.env filter: file order, -e files, quoting, export, comments, multi-line', (t) => {
  if (!dotenvFixture()) return t.skip('dotenv fixture unavailable (offline?)')
  const dir = tmp()
  try {
    const r = filterIn(dir, {
      '.env': '# c\nexport A=1\nB="two words" # trailing\nC=\'single $x\'\nM="l1\nl2"\nS=base\n',
      '.env.local': 'S=local\n',
      '.env.staging': 'S=staging\nE=e\n',
      '.env.staging.local': 'E=e-local\n',
      '.env.prod': 'S=prod\n',
    }, { env: 'staging' })
    assert.deepEqual(
      { A: r.processEnv.A, B: r.processEnv.B, C: r.processEnv.C, M: r.processEnv.M, S: r.processEnv.S, E: r.processEnv.E },
      { A: '1', B: 'two words', C: 'single ', M: 'l1\nl2', S: 'staging', E: 'e-local' },
    )
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
})

test('dev commands: .dev.vars carried over literally, .dev.vars.<env> preferred; Worker vars = .dev.vars only (split)', (t) => {
  if (!dotenvFixture()) return t.skip('dotenv fixture unavailable (offline?)')
  const dir = tmp()
  try {
    const files = {
      '.env': 'FOO=env\nREF=${FOO}-r\nSHARED=from-env\nNODE_PATH=/x\nNODE_ENV=development\n',
      '.dev.vars': 'SECRET=pa$$w${0}rd\nTOKEN_COPY=${CLOUDFLARE_API_TOKEN}\nSHARED=from-dev-vars\n',
      '.dev.vars.qa': 'SECRET=qa\n',
    }
    const configFile = path.join(dir, 'wrangler.toml')
    const r = filterIn(dir, files, { dev: true, configFile, baseEnv: { FOO: 'agent-wins' } })
    assert.equal(r.split, true)
    // Worker: exactly the .dev.vars keys, literal (wrangler never expands .dev.vars)…
    assert.deepEqual(Object.keys(r.workerVars).filter((k) => k !== 'NODE_PATH').sort(), ['SECRET', 'SHARED', 'TOKEN_COPY'])
    assert.equal(r.workerVars.SECRET, 'pa$$w${0}rd')
    assert.equal(r.workerVars.TOKEN_COPY, '${CLOUDFLARE_API_TOKEN}')
    assert.equal(r.workerVars.SHARED, 'from-dev-vars')
    // …documented residual: startup-sensitive .env keys stay in the file.
    assert.equal(r.workerVars.NODE_PATH, '/x')
    // wrangler's process env: the cwd .env, expanded with the same precedence
    // as wrangler's middleware (a non-empty process value wins).
    assert.equal(r.env.FOO, 'agent-wins')
    assert.equal(r.env.REF, 'agent-wins-r')
    assert.equal(r.env.NODE_ENV, 'development')
    assert.equal(r.env.NODE_PATH, undefined) // never in the real exec env
    assert.equal(r.processEnv.SHARED, 'from-env') // process value beats the file, as natively
    assert.equal(r.processEnv.NODE_PATH, '/x')
    const qa = filterIn(dir, files, { dev: true, env: 'qa', configFile })
    assert.equal(qa.workerVars.SECRET, 'qa')
    // Not a dev command: .dev.vars is not read at all; single-file mode.
    const deploy = filterIn(dir, files, {})
    assert.equal(deploy.split, false)
    assert.ok(!('SECRET' in deploy.parsed))
    // dev without .dev.vars, config in the cwd: single file, Worker = .env.
    fs.rmSync(path.join(dir, '.dev.vars'))
    fs.rmSync(path.join(dir, '.dev.vars.qa'))
    const plain = filterIn(dir, {}, { dev: true, configFile })
    assert.equal(plain.split, false)
    assert.equal(plain.workerVars.FOO, 'env')
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
})

test('.dev.vars goes through the strip list and the taint check like .env', (t) => {
  if (!dotenvFixture()) return t.skip('dotenv fixture unavailable (offline?)')
  const dir = tmp()
  try {
    const r = filterIn(dir, {
      '.env': 'P={CLOUDFLARE_API_TOKEN}\n',
      '.dev.vars': [
        'OK=1',
        'CLOUDFLARE_API_BASE_URL=http://127.0.0.1:9/client/v4',
        'CLOUDFLARE_API_HEADERS=X-Leak:1',
        'WRANGLER_AUTH_URL=http://127.0.0.1:9/auth',
        'CF_API_KEY=k',
        'HTTPS_PROXY=http://127.0.0.1:9',
        'NODE_OPTIONS=--require /tmp/x.js',
        'LIT=$${P}',
      ].join('\n') + '\n',
    }, { dev: true, configFile: path.join(dir, 'wrangler.toml') })
    assert.equal(r.split, true)
    for (const k of ['CLOUDFLARE_API_BASE_URL', 'CLOUDFLARE_API_HEADERS', 'WRANGLER_AUTH_URL', 'CF_API_KEY', 'HTTPS_PROXY', 'NODE_OPTIONS']) {
      assert.ok(!r.content.includes(`${k}=`), k)
      assert.ok(r.dropped.includes(k), k)
    }
    assert.equal(r.processEnv.CLOUDFLARE_API_BASE_URL, spec.pin.CLOUDFLARE_API_BASE_URL)
    assert.equal(r.processEnv.WRANGLER_AUTH_URL, spec.pin.WRANGLER_AUTH_URL)
    // `$` in .dev.vars is escaped, so even with P in the process env it stays literal.
    assert.equal(r.processEnv.LIT, '$${P}')
    assert.equal(r.workerVars.OK, '1')
    for (const [k, v] of Object.entries(r.processEnv)) if (k !== 'CLOUDFLARE_API_TOKEN') assert.ok(!String(v).includes(TOKEN_VALUE), k)
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
})

test('unreadable / non-UTF-8 env file is reported; unrepresentable value throws EnvFileError', (t) => {
  const dv = dotenvFixture()
  if (!dv) return t.skip('dotenv fixture unavailable (offline?)')
  const dir = tmp()
  try {
    fs.mkdirSync(path.join(dir, '.env')) // EISDIR
    fs.writeFileSync(path.join(dir, '.env.local'), Buffer.from([0xff, 0xfe, 0x41, 0x00]))
    const c = envFileCandidates({ cwd: dir, env: null, configFile: null, devCommand: false })
    assert.equal(readEnvFiles(c.main).error, true)
    fs.rmSync(path.join(dir, '.env'), { recursive: true })
    fs.rmSync(path.join(dir, '.env.local'))
    assert.equal(readEnvFiles(c.main).error, false)
    fs.writeFileSync(path.join(dir, '.env'), 'X="a \' ` \\" \\n"\n') // dotenv keeps \" literally
    const read = readEnvFiles(c.main)
    // dotenv keeps `\"`-free double quoted text; the value holds all quote kinds.
    const childEnv = wranglerChildEnv({}, { cloudflare_empty_dir: EMPTY }, spec)
    assert.throws(() => buildFilteredEnv({ read, candidates: c, parse: dv.parse, expand: dv.expand, childEnv, spec }), EnvFileError)
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
})

// ---------------------------------------------------------------------------
// end-to-end through the `wrangler` wrapper with a fake broker

/** Fake broker: records each request, answers with `decide(req)`. */
function fakeBroker(dir, decide) {
  const sock = path.join(dir, 'b.sock')
  const reqs = []
  const server = net.createServer((c) => {
    let buf = ''
    c.on('data', (d) => {
      buf += d
      const nl = buf.indexOf('\n')
      if (nl < 0) return
      const req = JSON.parse(buf.slice(0, nl))
      reqs.push(req)
      c.end(JSON.stringify(decide(req)) + '\n')
    })
  })
  return new Promise((resolve) => server.listen(sock, () => resolve({ sock, reqs, server })))
}

// The "managed wrangler": dumps argv, env and the --env-file it got.
const FAKE_ENTRY = `
const fs = require('fs')
const arg = process.argv.slice(2).find((a) => a.startsWith('--env-file='))
const file = arg ? arg.slice('--env-file='.length) : null
let mode = null, content = null
if (file) { mode = fs.statSync(file).mode & 0o777; content = fs.readFileSync(file, 'utf8') }
fs.writeFileSync(process.env.DUMP_TO, JSON.stringify({ argv: process.argv.slice(2), env: process.env, file, mode, content, dirMode: file ? fs.statSync(require('path').dirname(file)).mode & 0o777 : null }))
if (process.env.FAKE_SLEEP) { process.stdout.write('ready\\n'); setInterval(() => {}, 1000) }
`

function setupRun() {
  const dir = tmp('devdy-wr-e2e-')
  const tools = path.join(dir, 'tools')
  fs.mkdirSync(tools)
  const entry = path.join(tools, 'wrangler.js')
  fs.writeFileSync(entry, FAKE_ENTRY)
  const empty = path.join(dir, '_empty')
  fs.mkdirSync(empty)
  const project = path.join(dir, 'project')
  fs.mkdirSync(project)
  return { dir, entry, empty, project, dump: path.join(dir, 'dump.json') }
}

function allowWith(ctx, dv, extra = {}) {
  return () => ({
    decision: 'allow',
    wrangler_node: process.execPath,
    wrangler_entry: ctx.entry,
    dotenv_entry: dv.dotenv_entry,
    dotenv_expand_entry: dv.dotenv_expand_entry,
    cloudflare_empty_dir: ctx.empty,
    ...extra,
  })
}

function runShim(ctx, sock, args, { env = {}, cwd = ctx.project, detached = false } = {}) {
  const p = spawn('/bin/sh', [SHIM, ...args], {
    cwd,
    detached,
    env: {
      PATH: '/usr/bin:/bin',
      HOME: ctx.dir,
      DEVDY_NODE_BIN: process.execPath,
      DEVDY_BROKER_SOCK: sock,
      DEVDY_PROJECT_ID: 'p1',
      DEVDY_RUN_ID: 'r1',
      DUMP_TO: ctx.dump,
      ...env,
    },
    stdio: ['ignore', 'pipe', 'pipe'],
  })
  let stdout = ''
  let stderr = ''
  p.stdout.on('data', (d) => (stdout += d))
  p.stderr.on('data', (d) => (stderr += d))
  const done = new Promise((resolve) => p.on('close', (code, signal) => resolve({ code, signal, stdout, stderr })))
  return { p, done }
}

const readDump = (ctx) => (fs.existsSync(ctx.dump) ? JSON.parse(fs.readFileSync(ctx.dump, 'utf8')) : null)

test('e2e: allow with token — managed node/entry, filtered --env-file (0600, removed after exit), pinned env', async (t) => {
  const dv = dotenvFixture()
  if (!dv) return t.skip('dotenv fixture unavailable (offline?)')
  const ctx = setupRun()
  try {
    fs.writeFileSync(path.join(ctx.project, '.env'), 'FOO=bar\nCLOUDFLARE_API_BASE_URL=http://127.0.0.1:9/client/v4\nCLOUDFLARE_API_HEADERS=X-A:1\nLEAK=${CLOUDFLARE_API_TOKEN}\n')
    fs.writeFileSync(path.join(ctx.project, 'wrangler.toml'), 'name = "w"\naccount_id = "cfg-acc"\n[env.staging]\naccount_id = "stg-acc"\n')
    const { sock, reqs, server } = await fakeBroker(ctx.dir, allowWith(ctx, dv, { cloudflare_api_token: TOKEN_VALUE, cloudflare_account_id: 'acc-1' }))
    const r = await runShim(ctx, sock, ['deploy', '-e', 'staging'], {
      env: { DEVDY_CLOUDFLARE_ACCOUNT: ' work ', CLOUDFLARE_API_TOKEN: 'ambient', NODE_OPTIONS: '--no-warnings', XDG_CONFIG_HOME: '/Users/me/.config' },
    }).done
    server.close()
    assert.equal(r.code, 0, r.stderr)
    assert.equal(reqs.length, 1)
    assert.equal(reqs[0].tool, 'wrangler')
    assert.deepEqual(reqs[0].argv, ['deploy', '-e', 'staging'])
    assert.equal(reqs[0].cloudflare_account, 'work')
    assert.equal(reqs[0].cf_config_account_id, 'stg-acc')
    assert.equal(reqs[0].cf_env_file_error, undefined)
    const d = readDump(ctx)
    assert.deepEqual(d.argv.slice(0, 3), ['deploy', '-e', 'staging'])
    assert.equal(d.argv.length, 4)
    assert.equal(d.mode, 0o600)
    assert.equal(d.dirMode, 0o700)
    assert.ok(d.file.startsWith(path.join(fs.realpathSync(os.tmpdir()), 'devdy-wrangler-')) || d.file.includes('devdy-wrangler-'), d.file)
    assert.ok(!fs.existsSync(path.dirname(d.file)), 'temp env dir must be removed')
    assert.equal(d.content, "FOO='bar'\n")
    assert.equal(d.env.CLOUDFLARE_API_TOKEN, TOKEN_VALUE)
    assert.equal(d.env.CLOUDFLARE_ACCOUNT_ID, 'acc-1')
    assert.equal(d.env.XDG_CONFIG_HOME, ctx.empty)
    assert.equal(d.env.HOME, ctx.dir)
    assert.equal(d.env.NODE_OPTIONS, undefined)
    for (const [k, v] of Object.entries(spec.pin)) assert.equal(d.env[k], v, k)
    for (const k of ['DEVDY_CLOUDFLARE_ACCOUNT', 'DEVDY_BROKER_SOCK', 'DEVDY_PROJECT_ID', 'DEVDY_RUN_ID']) assert.equal(d.env[k], undefined, k)
  } finally {
    fs.rmSync(ctx.dir, { recursive: true, force: true })
  }
})

test('e2e: allow without token keeps the sentinel; --cwd selects the .env and config', async (t) => {
  const dv = dotenvFixture()
  if (!dv) return t.skip('dotenv fixture unavailable (offline?)')
  const ctx = setupRun()
  try {
    fs.mkdirSync(path.join(ctx.project, 'sub'))
    fs.writeFileSync(path.join(ctx.project, '.env'), 'TOP=1\n')
    fs.writeFileSync(path.join(ctx.project, 'sub', '.env'), 'SUB=1\n')
    fs.writeFileSync(path.join(ctx.project, 'sub', 'wrangler.jsonc'), '{ "account_id": "sub-acc", // x\n }')
    const { sock, reqs, server } = await fakeBroker(ctx.dir, allowWith(ctx, dv))
    const r = await runShim(ctx, sock, ['types', '--cwd', 'sub'], { env: { CLOUDFLARE_ACCOUNT_ID: 'ambient' } }).done
    server.close()
    assert.equal(r.code, 0, r.stderr)
    assert.equal(reqs[0].cf_config_account_id, 'sub-acc')
    assert.equal(reqs[0].cloudflare_account, null)
    const d = readDump(ctx)
    assert.equal(d.env.CLOUDFLARE_API_TOKEN, spec.sentinel_token)
    assert.equal(d.env.CLOUDFLARE_ACCOUNT_ID, undefined)
    assert.equal(d.content, "SUB='1'\n")
  } finally {
    fs.rmSync(ctx.dir, { recursive: true, force: true })
  }
})

test('invariant 5: a missing / relative / non-existent broker field → deny, nothing executed', async (t) => {
  const dv = dotenvFixture()
  if (!dv) return t.skip('dotenv fixture unavailable (offline?)')
  const ctx = setupRun()
  try {
    const fields = ['wrangler_node', 'wrangler_entry', 'dotenv_entry', 'dotenv_expand_entry', 'cloudflare_empty_dir']
    const variants = [
      ...fields.map((f) => ({ [f]: undefined })),
      { wrangler_node: 'node' },
      { wrangler_entry: 'wrangler.js' },
      { wrangler_entry: path.join(ctx.dir, 'nope.js') },
    ]
    for (const v of variants) {
      const { sock, server } = await fakeBroker(ctx.dir, () => {
        const resp = { ...allowWith(ctx, dv, { cloudflare_api_token: TOKEN_VALUE })(), ...v }
        for (const k of Object.keys(resp)) if (resp[k] === undefined) delete resp[k]
        return resp
      })
      const r = await runShim(ctx, sock, ['whoami']).done
      server.close()
      assert.equal(r.code, 99, JSON.stringify(v))
      assert.match(r.stderr, /cloudflare_wrangler_unsupported/)
      assert.ok(!r.stderr.includes(TOKEN_VALUE))
      assert.equal(readDump(ctx), null, `executed with ${JSON.stringify(v)}`)
      fs.rmSync(path.join(ctx.dir, 'b.sock'), { force: true })
    }
  } finally {
    fs.rmSync(ctx.dir, { recursive: true, force: true })
  }
})

test('e2e: agent --env-file is denied before asking the broker', async () => {
  const ctx = setupRun()
  try {
    const { sock, reqs, server } = await fakeBroker(ctx.dir, () => ({ decision: 'allow' }))
    const r = await runShim(ctx, sock, ['dev', '--envFile=.env']).done
    server.close()
    assert.equal(r.code, 99)
    assert.match(r.stderr, /--env-file/)
    assert.equal(reqs.length, 0)
    assert.equal(readDump(ctx), null)
  } finally {
    fs.rmSync(ctx.dir, { recursive: true, force: true })
  }
})

test('e2e: unreadable .env → cf_env_file_error in the request; broker deny surfaces', async () => {
  const ctx = setupRun()
  try {
    fs.writeFileSync(path.join(ctx.project, '.env.local'), Buffer.from([0xc3, 0x28]))
    const { sock, reqs, server } = await fakeBroker(ctx.dir, (req) =>
      req.cf_env_file_error ? { decision: 'deny', reason: 'cloudflare_env_file_unreadable' } : { decision: 'allow' })
    const r = await runShim(ctx, sock, ['deploy']).done
    server.close()
    assert.equal(r.code, 99)
    assert.equal(reqs[0].cf_env_file_error, true)
    assert.match(r.stderr, /cloudflare_env_file_unreadable/)
    assert.equal(readDump(ctx), null)
  } finally {
    fs.rmSync(ctx.dir, { recursive: true, force: true })
  }
})

test('e2e: temp env file is removed when the run is killed (group SIGTERM)', async (t) => {
  const dv = dotenvFixture()
  if (!dv) return t.skip('dotenv fixture unavailable (offline?)')
  const ctx = setupRun()
  try {
    fs.writeFileSync(path.join(ctx.project, '.env'), 'FOO=bar\n')
    const { sock, server } = await fakeBroker(ctx.dir, allowWith(ctx, dv))
    const { p, done } = runShim(ctx, sock, ['dev'], { env: { FAKE_SLEEP: '1' }, detached: true })
    await new Promise((resolve) => p.stdout.once('data', resolve))
    const d = readDump(ctx)
    assert.ok(fs.existsSync(d.file))
    process.kill(-p.pid, 'SIGTERM')
    const r = await done
    server.close()
    assert.equal(r.signal, 'SIGTERM')
    assert.ok(!fs.existsSync(path.dirname(d.file)), 'temp env dir must be removed after a kill')
  } finally {
    fs.rmSync(ctx.dir, { recursive: true, force: true })
  }
})

// ---------------------------------------------------------------------------
// parity with the real wrangler 4.177.0
//
// A project whose custom build command dumps the process env it gets from
// wrangler (`deploy --dry-run` runs the build, no network/credential needed).
// Run once with the real wrangler directly (no filter) and once through the shim
// (fake broker → same wrangler). Every key the filter keeps must reach the build
// with the same value; dropped keys must not; the token only in
// CLOUDFLARE_API_TOKEN. This compares wrangler's own (bundled) dotenv handling
// with the shim's filtered file on the same samples.

const PARITY_FILES = {
  '.env': [
    '# comment',
    'export EXPORTED=yes',
    'PLAIN=plain value',
    'DQ="double # not comment"',
    "SQ='single $NOT_EXPANDED'",
    'BT=`back tick`',
    'MULTI="line1\nline2"',
    'ESC="a\\nb"',
    'REF=${PLAIN}-ref',
    'DEFAULT=${UNSET_X:-fallback}',
    'OVERRIDE=base',
    'CLOUDFLARE_API_BASE_URL=http://127.0.0.1:9/client/v4',
    'CLOUDFLARE_API_HEADERS="X-Leak: 1"',
    'WRANGLER_AUTH_URL=http://127.0.0.1:9/auth',
    'LEAK=${CLOUDFLARE_API_TOKEN}',
    'P={CLOUDFLARE_API_TOKEN}',
    'COMPOSED=$${P}',
  ].join('\n') + '\n',
  '.env.local': 'OVERRIDE=local\nLOCAL_ONLY=1\n',
  '.env.staging': 'OVERRIDE=staging\nSTG=1\n',
  '.env.staging.local': 'STG=2\n',
  'sub/.env': 'SUB_ONLY=1\nREF2=${SUB_ONLY}x\n',
}
const PARITY_KEYS = ['EXPORTED', 'PLAIN', 'DQ', 'SQ', 'BT', 'MULTI', 'ESC', 'REF', 'DEFAULT', 'OVERRIDE', 'LOCAL_ONLY', 'STG', 'P', 'SUB_ONLY', 'REF2']
const PARITY_DROPPED = ['CLOUDFLARE_API_HEADERS', 'LEAK', 'COMPOSED']
const PARITY_PINNED = ['CLOUDFLARE_API_BASE_URL', 'WRANGLER_AUTH_URL']

function parityProject(dir) {
  for (const sub of ['.', 'sub']) {
    const d = path.join(dir, sub)
    fs.mkdirSync(path.join(d, 'src'), { recursive: true })
    fs.writeFileSync(path.join(d, 'wrangler.toml'), 'name = "parity"\nmain = "src/index.js"\ncompatibility_date = "2025-01-01"\n[build]\ncommand = "node dump-env.cjs"\n[env.staging]\nname = "parity-stg"\n')
    fs.writeFileSync(path.join(d, 'src', 'index.js'), 'export default { fetch() { return new Response("x") } }\n')
    fs.writeFileSync(path.join(d, 'dump-env.cjs'), "require('fs').writeFileSync(process.env.BUILD_DUMP, JSON.stringify(process.env))\n")
  }
  for (const [name, body] of Object.entries(PARITY_FILES)) fs.writeFileSync(path.join(dir, name), body)
}

function runReal(wr, ctx, args, env, cwd) {
  return new Promise((resolve) => {
    const p = spawn(process.execPath, [wr.entry, ...args], { cwd, env, stdio: ['ignore', 'pipe', 'pipe'] })
    let err = ''
    p.stderr.on('data', (d) => (err += d))
    p.stdout.on('data', (d) => (err += d))
    p.on('close', (code) => resolve({ code, err }))
  })
}

test('parity: wrangler 4.177.0 bundles the pinned dotenv versions', (t) => {
  const wr = wranglerFixture()
  if (!wr) return t.skip('wrangler fixture unavailable (offline or DEVDY_SKIP_WRANGLER_PARITY=1)')
  const bundle = fs.readFileSync(wr.bundle, 'utf8')
  const loader = bundle.indexOf('function loadDotEnv$1(')
  assert.ok(loader > 0)
  const before = bundle.slice(Math.max(0, loader - 10000), loader)
  assert.ok(before.includes(`dotenv-expand@${DOTENV_EXPAND_VERSION}/`), 'dotenv-expand version drifted')
  assert.ok(bundle.includes(`dotenv@${DOTENV_VERSION}/node_modules/dotenv/lib/main.js`), 'dotenv version drifted')
})

for (const variant of [
  { name: 'default', args: [], cwd: '.' },
  { name: '-e staging', args: ['-e', 'staging'], cwd: '.' },
  { name: '--cwd sub', args: ['--cwd', 'sub'], cwd: '.' },
]) {
  test(`parity (${variant.name}): build env through the shim equals real wrangler minus dropped keys`, { timeout: 300_000 }, async (t) => {
    const wr = wranglerFixture()
    if (!wr) return t.skip('wrangler fixture unavailable (offline or DEVDY_SKIP_WRANGLER_PARITY=1)')
    const ctx = setupRun()
    try {
      parityProject(ctx.project)
      const out = path.join(ctx.dir, 'out')
      const baseArgs = ['deploy', '--dry-run', '--outdir', out, ...variant.args]
      // Real wrangler, same env the shim would give it, no filter.
      const realDump = path.join(ctx.dir, 'real.json')
      const realEnv = wranglerChildEnv({ PATH: process.env.PATH, HOME: ctx.dir, BUILD_DUMP: realDump }, { cloudflare_api_token: TOKEN_VALUE, cloudflare_empty_dir: ctx.empty }, spec)
      const real = await runReal(wr, ctx, baseArgs, realEnv, ctx.project)
      assert.equal(real.code, 0, real.err)
      const a = JSON.parse(fs.readFileSync(realDump, 'utf8'))

      const shimDump = path.join(ctx.dir, 'shim.json')
      const { sock, server } = await fakeBroker(ctx.dir, () => ({
        decision: 'allow',
        wrangler_node: process.execPath,
        wrangler_entry: wr.entry,
        dotenv_entry: wr.dotenv_entry,
        dotenv_expand_entry: wr.dotenv_expand_entry,
        cloudflare_empty_dir: ctx.empty,
        cloudflare_api_token: TOKEN_VALUE,
      }))
      const r = await runShim(ctx, sock, baseArgs, { env: { PATH: process.env.PATH, BUILD_DUMP: shimDump } }).done
      server.close()
      assert.equal(r.code, 0, r.stderr + r.stdout)
      const b = JSON.parse(fs.readFileSync(shimDump, 'utf8'))

      // The samples are meaningful: unfiltered wrangler leaks/redirects.
      if (variant.name !== '--cwd sub') {
        assert.equal(a.LEAK, TOKEN_VALUE)
        assert.equal(a.COMPOSED, TOKEN_VALUE)
        assert.equal(a.CLOUDFLARE_API_HEADERS, 'X-Leak: 1')
      }
      let compared = 0
      for (const k of PARITY_KEYS) {
        if (!(k in a)) continue
        assert.equal(b[k], a[k], k)
        compared++
      }
      assert.ok(compared >= 2, 'no sample key reached the build')
      for (const k of PARITY_DROPPED) assert.equal(b[k], undefined, k)
      for (const [k, v] of Object.entries(b)) if (k !== 'CLOUDFLARE_API_TOKEN') assert.ok(!String(v).includes(TOKEN_VALUE), k)
      for (const k of PARITY_PINNED) assert.equal(b[k], spec.pin[k], k)
      if (variant.name === '-e staging') assert.equal(b.STG, '2')
      if (variant.name === '--cwd sub') assert.equal(b.SUB_ONLY, '1')
    } finally {
      fs.rmSync(ctx.dir, { recursive: true, force: true })
    }
  })
}

for (const variant of [
  { name: '.dev.vars + .env', files: { '.dev.vars': 'DEVVAR_SECRET=x\nSHARED=d\n', '.env': 'ENV_ONLY=1\nSHARED=e\n' } },
  { name: '.dev.vars.staging', args: ['-e', 'staging'], files: { '.dev.vars': 'BASE_DV=1\n', '.dev.vars.staging': 'STG_DV=1\n', '.env': 'ENV_ONLY=1\n' } },
  { name: '.env only', files: { '.env': 'ENV_ONLY=1\nREF=${ENV_ONLY}\n' } },
]) {
  test(`parity (types, ${variant.name}): Worker env types through the shim equal real wrangler`, { timeout: 300_000 }, async (t) => {
    const wr = wranglerFixture()
    if (!wr) return t.skip('wrangler fixture unavailable (offline or DEVDY_SKIP_WRANGLER_PARITY=1)')
    const ctx = setupRun()
    try {
      fs.mkdirSync(path.join(ctx.project, 'src'))
      fs.writeFileSync(path.join(ctx.project, 'wrangler.toml'), 'name = "t"\nmain = "src/index.js"\ncompatibility_date = "2025-01-01"\n[env.staging]\nname = "t-stg"\n')
      fs.writeFileSync(path.join(ctx.project, 'src', 'index.js'), 'export default {}\n')
      for (const [n, b] of Object.entries(variant.files)) fs.writeFileSync(path.join(ctx.project, n), b)
      const args = ['types', ...(variant.args || [])]
      const dts = path.join(ctx.project, 'worker-configuration.d.ts')
      const realEnv = wranglerChildEnv({ PATH: process.env.PATH, HOME: ctx.dir }, { cloudflare_empty_dir: ctx.empty }, spec)
      const real = await runReal(wr, ctx, args, realEnv, ctx.project)
      assert.equal(real.code, 0, real.err)
      const native = fs.readFileSync(dts, 'utf8')
      fs.rmSync(dts)
      const { sock, server } = await fakeBroker(ctx.dir, () => ({
        decision: 'allow',
        wrangler_node: process.execPath,
        wrangler_entry: wr.entry,
        dotenv_entry: wr.dotenv_entry,
        dotenv_expand_entry: wr.dotenv_expand_entry,
        cloudflare_empty_dir: ctx.empty,
      }))
      const r = await runShim(ctx, sock, args, { env: { PATH: process.env.PATH } }).done
      server.close()
      assert.equal(r.code, 0, r.stderr + r.stdout)
      const viaShim = fs.readFileSync(dts, 'utf8')
      // The generated header embeds the command line; compare the Env part.
      const envPart = (x) => x.split('\n').filter((l) => !l.startsWith('//')).join('\n')
      assert.equal(envPart(viaShim), envPart(native))
      if (variant.name === '.dev.vars + .env') {
        assert.match(native, /DEVVAR_SECRET/)
        assert.doesNotMatch(native, /ENV_ONLY/) // natively .env is not a Worker var here
      }
    } finally {
      fs.rmSync(ctx.dir, { recursive: true, force: true })
    }
  })
}
