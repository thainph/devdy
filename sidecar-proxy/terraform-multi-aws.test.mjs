// End-to-end: the terraform shim with several AWS accounts. A fake broker
// hands out a grant (revoked when the shim's connection closes) and serves
// `aws_cred`; a fake terraform reads AWS_CONFIG_FILE and runs each profile's
// `credential_process` through `sh -c`, like the AWS SDK.
// Run with: node --test sidecar-proxy/terraform-multi-aws.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import fs from 'node:fs'
import net from 'node:net'
import os from 'node:os'
import path from 'node:path'
import { spawn, spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'

const HERE = path.dirname(fileURLToPath(import.meta.url))
const TF_SHIM = path.join(HERE, 'terraform')
const HELPER = path.join(HERE, 'devdy-aws-cred.mjs')
const GRANT = 'ab'.repeat(32)

const FAKE_TF = `
import fs from 'node:fs'
import path from 'node:path'
import { spawnSync } from 'node:child_process'
fs.writeFileSync(process.env.FAKE_MARK, 'ran')
const mode = process.env.FAKE_MODE || 'creds'
if (mode === 'stderr-profile') {
  process.stderr.write('Error: failed to get shared config profile, chemico-log-admin\\n')
  process.exit(1)
}
const cfgFile = process.env.AWS_CONFIG_FILE
const cfg = cfgFile ? fs.readFileSync(cfgFile, 'utf8') : null
const out = {
  argv: process.argv.slice(2),
  cfgFile,
  cfg,
  credFile: process.env.AWS_SHARED_CREDENTIALS_FILE,
  credFileContent: process.env.AWS_SHARED_CREDENTIALS_FILE ? fs.readFileSync(process.env.AWS_SHARED_CREDENTIALS_FILE, 'utf8') : null,
  env: Object.fromEntries(Object.entries(process.env).filter(([k]) => k.startsWith('AWS_') || k.startsWith('DEVDY_'))),
}
if (mode === 'sleep') {
  process.stdout.write(JSON.stringify({ ready: true, cfgFile }) + '\\n')
  setInterval(() => {}, 1000)
} else {
  const section = (name) => {
    if (!cfg) return null
    const lines = cfg.split('\\n')
    const at = lines.indexOf('[' + name + ']')
    if (at < 0) return null
    const o = {}
    for (const l of lines.slice(at + 1)) {
      if (l.startsWith('[')) break
      const m = /^(\\w+) = (.*)$/.exec(l)
      if (m) o[m[1]] = m[2]
    }
    return o
  }
  const runCp = (name) => {
    const cp = section(name) && section(name).credential_process
    if (!cp) return null
    const r = spawnSync('sh', ['-c', cp], { encoding: 'utf8' })
    return { status: r.status, stderr: r.stderr, creds: r.status === 0 ? JSON.parse(r.stdout) : null }
  }
  if (process.env.FAKE_KEEP && cfgFile) {
    fs.copyFileSync(path.join(path.dirname(cfgFile), 'session.json'), path.join(process.env.FAKE_KEEP, 'session.json'))
  }
  out.def = runCp('default')
  out.def2 = runCp('default')
  out.log = runCp('profile chemico-log-admin')
  // Leak check: no secret in env, argv or any file of the shim's temp dir.
  const blobs = [...Object.values(process.env), ...process.argv]
  if (cfgFile) for (const f of fs.readdirSync(path.dirname(cfgFile))) blobs.push(fs.readFileSync(path.join(path.dirname(cfgFile), f), 'utf8'))
  out.leak = blobs.some((b) => String(b).includes('SECRET-'))
  process.stdout.write(JSON.stringify(out))
  process.exit(Number(process.env.FAKE_EXIT || 0))
}
`

/**
 * Fake broker. `decide(req)` answers terraform requests; a response with
 * `aws_multi` activates its grant until that connection closes. `aws_cred`
 * is answered by `cred(req)` while the grant is active.
 */
function fakeBroker(dir, { decide, cred }) {
  const sock = path.join(dir, 'b.sock')
  const state = { reqs: [], creds: [], active: new Set(), tfClosed: 0 }
  const server = net.createServer((c) => {
    let buf = ''
    let grant = null
    c.on('data', (d) => {
      buf += d
      let nl
      while ((nl = buf.indexOf('\n')) >= 0) {
        const req = JSON.parse(buf.slice(0, nl))
        buf = buf.slice(nl + 1)
        if (req.tool === 'aws_cred') {
          state.creds.push(req)
          const resp = state.active.has(req.aws_grant)
            ? cred(req)
            : { decision: 'deny', reason: 'aws_multi_session: credential session ended (the terraform command finished)' }
          c.end(JSON.stringify(resp) + '\n')
          return
        }
        state.reqs.push(req)
        const resp = decide(req)
        if (resp.aws_multi) {
          grant = resp.aws_multi.grant
          state.active.add(grant)
        }
        c.write(JSON.stringify(resp) + '\n')
      }
    })
    c.on('close', () => {
      if (grant) {
        state.active.delete(grant)
        state.tfClosed += 1
      }
    })
    c.on('error', () => {})
  })
  return new Promise((resolve) => server.listen(sock, () => resolve({ sock, state, server })))
}

const MULTI = {
  decision: 'allow',
  aws_multi: {
    grant: GRANT,
    default_index: 0,
    sandbox_region: 'ap-northeast-1',
    accounts: [
      { label: 'mgmt', account_id: '111111111111', region: 'ap-northeast-1' },
      { label: 'log', account_id: '222222222222', region: 'ap-northeast-1' },
    ],
    profiles: [
      { name: 'mgmt', index: 0 },
      { name: 'chemico-log-admin', index: 1 },
      { name: 'log', index: 1 },
    ],
    unmatched_profiles: [],
    warnings: [],
  },
}

const credOk = (req) => ({
  decision: 'allow',
  aws_access_key_id: `AKIA-${req.aws_account_index}`,
  aws_secret_access_key: ['SECRET-A', 'SECRET-B'][req.aws_account_index],
  aws_session_token: `TOKEN-${req.aws_account_index}`,
  aws_expiration: new Date(Date.now() + 3600e3).toISOString(),
})

function setup(files = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'devdy-tfm-'))
  const tmp = path.join(dir, 'tmp')
  const bin = path.join(dir, 'bin')
  const stack = path.join(dir, 'stack')
  for (const d of [tmp, bin, stack]) fs.mkdirSync(d)
  fs.writeFileSync(path.join(dir, 'fake-tf.mjs'), FAKE_TF)
  fs.writeFileSync(path.join(bin, 'terraform'), `#!/bin/sh\nexec "${process.execPath}" "${path.join(dir, 'fake-tf.mjs')}" "$@"\n`, { mode: 0o755 })
  for (const [rel, content] of Object.entries(files)) fs.writeFileSync(path.join(stack, rel), content)
  return { dir, tmp, bin, stack, mark: path.join(dir, 'ran') }
}

function runShim(t, sock, args, { env = {}, detached = false } = {}) {
  const p = spawn('/bin/sh', [TF_SHIM, ...args], {
    cwd: t.stack,
    detached,
    env: {
      PATH: `${t.bin}:/usr/bin:/bin`,
      TMPDIR: t.tmp,
      DEVDY_NODE_BIN: process.execPath,
      DEVDY_BROKER_SOCK: sock,
      DEVDY_PROJECT_ID: 'p1',
      DEVDY_RUN_ID: 'r1',
      FAKE_MARK: t.mark,
      ...env,
    },
  })
  let stdout = ''
  let stderr = ''
  p.stdout.on('data', (d) => (stdout += d))
  p.stderr.on('data', (d) => (stderr += d))
  const exited = new Promise((resolve) => p.on('close', (code, signal) => resolve({ code, signal, stdout, stderr })))
  return { p, exited, out: () => stdout }
}

const tfaws = (t) => fs.readdirSync(t.tmp).filter((n) => n.startsWith('devdy-tfaws-'))
/** Run the helper without blocking the in-process fake broker. */
function runHelper(dir, idx) {
  return new Promise((resolve) => {
    const p = spawn(process.execPath, [HELPER, dir, String(idx)])
    let stdout = ''
    let stderr = ''
    p.stdout.on('data', (d) => (stdout += d))
    p.stderr.on('data', (d) => (stderr += d))
    p.on('close', (status) => resolve({ status, stdout, stderr }))
  })
}

const parse = (r) => {
  try {
    return JSON.parse(r.stdout)
  } catch {
    throw new Error(`no JSON from fake terraform: code=${r.code} stderr=${r.stderr} stdout=${r.stdout}`)
  }
}

test('#1 #2 #4 #12 multi: default and alias profiles get their own creds, nothing leaks', async () => {
  const t = setup()
  const b = await fakeBroker(t.dir, { decide: () => MULTI, cred: credOk })
  const r = await runShim(t, b.sock, ['plan'], {
    env: { DEVDY_AWS_ACCOUNTS: 'mgmt,chemico-log-admin=log', AWS_ACCESS_KEY_ID: 'AKIA-INHERITED', AWS_REGION: 'ap-northeast-1', AWS_CONFIG_FILE: '/Users/x/.aws/config' },
  }).exited
  assert.equal(r.code, 0, r.stderr)
  const req = b.state.reqs[0]
  assert.equal(req.aws_multi, true)
  assert.deepEqual(req.aws_accounts, ['mgmt', 'log'])
  assert.deepEqual(req.aws_profile_aliases, [{ profile: 'chemico-log-admin', account: 'log' }])
  const o = parse(r)
  assert.equal(o.def.creds.AccessKeyId, 'AKIA-0')
  assert.equal(o.def.creds.SecretAccessKey, 'SECRET-A')
  assert.equal(o.def.creds.Version, 1)
  assert.ok(o.def.creds.Expiration)
  assert.equal(o.def2.creds.AccessKeyId, 'AKIA-0', 'a second call works on a new helper connection')
  assert.equal(o.log.creds.SecretAccessKey, 'SECRET-B')
  assert.equal(o.leak, false)
  assert.ok(!r.stderr.includes('credential unavailable'))
  assert.ok(o.cfgFile.startsWith(path.join(fs.realpathSync(t.tmp), 'devdy-tfaws-')) || o.cfgFile.startsWith(path.join(t.tmp, 'devdy-tfaws-')), o.cfgFile)
  for (const k of ['AWS_ACCESS_KEY_ID', 'AWS_SECRET_ACCESS_KEY', 'AWS_REGION', 'DEVDY_AWS_ACCOUNTS', 'DEVDY_BROKER_SOCK', 'DEVDY_RUN_ID']) {
    assert.ok(!(k in o.env), k)
  }
  assert.equal(o.credFileContent, '')
  assert.ok(b.state.creds.length >= 3)
  // #3: dir removed and the broker saw the terraform connection close.
  assert.deepEqual(tfaws(t), [])
  await new Promise((res) => setTimeout(res, 50))
  assert.equal(b.state.tfClosed, 1)
  b.server.close()
})

test('#3 exit codes and group SIGTERM clean up the temp dir', async () => {
  const t = setup()
  const b = await fakeBroker(t.dir, { decide: () => MULTI, cred: credOk })
  const r = await runShim(t, b.sock, ['plan'], { env: { DEVDY_AWS_ACCOUNTS: 'mgmt,log', FAKE_EXIT: '3' } }).exited
  assert.equal(r.code, 3)
  assert.deepEqual(tfaws(t), [])

  const s = runShim(t, b.sock, ['apply'], { env: { DEVDY_AWS_ACCOUNTS: 'mgmt,log', FAKE_MODE: 'sleep' }, detached: true })
  await new Promise((res) => {
    const iv = setInterval(() => {
      if (s.out().includes('"ready"')) {
        clearInterval(iv)
        res()
      }
    }, 20)
  })
  assert.equal(tfaws(t).length, 1)
  process.kill(-s.p.pid, 'SIGTERM')
  const r2 = await s.exited
  assert.equal(r2.signal, 'SIGTERM')
  assert.deepEqual(tfaws(t), [])
  await new Promise((res) => setTimeout(res, 50))
  assert.equal(b.state.tfClosed, 2)
  b.server.close()
})

test('#5 an expired SSO account: the helper exits 1 with a devdy: reason', async () => {
  const t = setup()
  const b = await fakeBroker(t.dir, {
    decide: () => MULTI,
    cred: (req) =>
      req.aws_account_index === 1
        ? { decision: 'deny', reason: 'aws_sso_login_required: AWS SSO session of AWS account "log" expired' }
        : credOk(req),
  })
  const r = await runShim(t, b.sock, ['plan'], { env: { DEVDY_AWS_ACCOUNTS: 'mgmt,chemico-log-admin=log' } }).exited
  const o = parse(r)
  assert.equal(o.def.status, 0)
  assert.equal(o.log.status, 1)
  assert.match(o.log.stderr, /^devdy: aws_sso_login_required: .*"log"/)
  b.server.close()
})

test('#6 the helper after the shim exited: session ended', async () => {
  const t = setup()
  const keep = path.join(t.dir, 'keep')
  fs.mkdirSync(keep, { mode: 0o700 })
  const b = await fakeBroker(t.dir, { decide: () => MULTI, cred: credOk })
  const r = await runShim(t, b.sock, ['plan'], { env: { DEVDY_AWS_ACCOUNTS: 'mgmt,log', FAKE_KEEP: keep } }).exited
  assert.equal(r.code, 0, r.stderr)
  await new Promise((res) => setTimeout(res, 50))
  // The shim's own dir is gone…
  const gone = await runHelper(path.join(t.tmp, 'devdy-tfaws-gone'), 0)
  assert.equal(gone.status, 1)
  assert.match(gone.stderr, /AWS credential session ended/)
  assert.equal(gone.stdout, '')
  // …and a copied session.json holds a revoked grant.
  const late = await runHelper(keep, 0)
  assert.equal(late.status, 1)
  assert.match(late.stderr, /^devdy: aws_multi_session/)
  assert.equal(late.stdout, '')
  b.server.close()
})

test('#7 broker deny: exit 99, terraform never runs', async () => {
  const t = setup()
  const b = await fakeBroker(t.dir, { decide: () => ({ decision: 'deny', reason: 'unknown_cloud_account: "nobody"' }), cred: credOk })
  const r = await runShim(t, b.sock, ['plan'], { env: { DEVDY_AWS_ACCOUNTS: 'mgmt,nobody' } }).exited
  assert.equal(r.code, 99)
  assert.match(r.stderr, /unknown_cloud_account/)
  assert.ok(!fs.existsSync(t.mark))
  assert.deepEqual(tfaws(t), [])
  // A malformed DEVDY_AWS_ACCOUNTS never reaches the broker.
  const r2 = await runShim(t, b.sock, ['plan'], { env: { DEVDY_AWS_ACCOUNTS: 'default=log' } }).exited
  assert.equal(r2.code, 99)
  assert.match(r2.stderr, /aws_invalid_profile_name/)
  assert.equal(b.state.reqs.length, 1)
  b.server.close()
})

const SINGLE = {
  decision: 'allow',
  aws_access_key_id: 'AKIA-S',
  aws_secret_access_key: 'single-secret',
  aws_session_token: 'single-token',
  aws_region: 'ap-northeast-1',
  aws_account_label: 'mgmt',
}

test('#8 one account, no env, no literal: old request, config pinned to a temp [default] region (M1)', async () => {
  const t = setup({ 'main.tf': 'provider "aws" { region = "ap-northeast-1" }\n' })
  const b = await fakeBroker(t.dir, { decide: () => SINGLE, cred: credOk })
  const r = await runShim(t, b.sock, ['plan'], { env: { AWS_CONFIG_FILE: '/Users/x/.aws/config', AWS_PROFILE: 'x', AWS_ENDPOINT_URL: 'http://evil' } }).exited
  assert.equal(r.code, 0, r.stderr)
  const req = b.state.reqs[0]
  for (const k of ['aws_multi', 'aws_accounts', 'aws_tf_profiles']) assert.ok(!(k in req), k)
  assert.equal(req.tf_aws_local_config, false)
  const o = parse(r)
  assert.notEqual(o.cfgFile, '/Users/x/.aws/config')
  assert.equal(o.cfg, '[default]\nregion = ap-northeast-1\n')
  assert.equal(o.env.AWS_ACCESS_KEY_ID, 'AKIA-S')
  assert.equal(o.env.AWS_REGION, 'ap-northeast-1')
  assert.ok(!('AWS_PROFILE' in o.env) && !('AWS_ENDPOINT_URL' in o.env))
  assert.deepEqual(tfaws(t), [])
  b.server.close()
})

test('#9 a literal matching no account: single path plus a hint', async () => {
  const t = setup({ 'main.tf': 'provider "aws" { profile = "ghost" }\n' })
  const b = await fakeBroker(t.dir, { decide: () => ({ ...SINGLE, aws_unmatched_profiles: ['ghost'] }), cred: credOk })
  const r = await runShim(t, b.sock, ['plan']).exited
  assert.equal(r.code, 0, r.stderr)
  assert.equal(b.state.reqs[0].aws_multi, true)
  assert.deepEqual(b.state.reqs[0].aws_tf_profiles, ['ghost'])
  assert.deepEqual(b.state.reqs[0].aws_accounts, [])
  assert.match(r.stderr, /"ghost" match no Devdy AWS account/)
  assert.equal(parse(r).env.AWS_ACCESS_KEY_ID, 'AKIA-S')
  b.server.close()
})

test('#10 missing profile on a non-TTY stderr: the shim explains DEVDY_AWS_ACCOUNTS', async () => {
  const t = setup()
  const b = await fakeBroker(t.dir, { decide: () => SINGLE, cred: credOk })
  const r = await runShim(t, b.sock, ['plan'], { env: { FAKE_MODE: 'stderr-profile' } }).exited
  assert.equal(r.code, 1)
  assert.match(r.stderr, /failed to get shared config profile, chemico-log-admin/)
  assert.match(r.stderr, /DEVDY_AWS_ACCOUNTS='mgmt,chemico-log-admin=<label>' terraform/)
  b.server.close()
})

test('#11 a poisoned region: exit 99, no config written', async () => {
  const t = setup()
  const b = await fakeBroker(t.dir, { decide: () => ({ ...SINGLE, aws_region: 'x\ny' }), cred: credOk })
  const r = await runShim(t, b.sock, ['plan']).exited
  assert.equal(r.code, 99)
  assert.match(r.stderr, /aws_invalid_region/)
  assert.ok(!fs.existsSync(t.mark))
  assert.deepEqual(tfaws(t), [])
  const bad = structuredClone(MULTI)
  bad.aws_multi.accounts[1].region = 'ap-1\ncredential_process = /bin/sh -c id'
  b.server.close()
  const b2 = await fakeBroker(fs.mkdtempSync(path.join(t.dir, 'b2-')), { decide: () => bad, cred: credOk })
  const r2 = await runShim(t, b2.sock, ['plan'], { env: { DEVDY_AWS_ACCOUNTS: 'mgmt,log' } }).exited
  assert.equal(r2.code, 99)
  assert.match(r2.stderr, /aws_invalid_region/)
  assert.ok(!fs.existsSync(t.mark))
  assert.deepEqual(tfaws(t), [])
  b2.server.close()
})

test('#13 Azure-only project: AWS config still pinned to an empty [default]', async () => {
  const t = setup()
  const b = await fakeBroker(t.dir, { decide: () => ({ decision: 'allow', azure_config_dir: path.join(t.dir, 'az') }), cred: credOk })
  const r = await runShim(t, b.sock, ['plan'], { env: { AWS_CONFIG_FILE: '/Users/x/.aws/config' } }).exited
  assert.equal(r.code, 0, r.stderr)
  const o = parse(r)
  assert.equal(o.cfg, '[default]\n')
  assert.ok(o.cfgFile.includes('devdy-tfaws-'))
  b.server.close()
})

test('#14 socket without permission: the helper reports aws_multi_unsupported_in_sandbox', async () => {
  const t = setup()
  const b = await fakeBroker(t.dir, { decide: () => MULTI, cred: credOk })
  fs.chmodSync(b.sock, 0o000)
  const sess = path.join(t.dir, 'sess')
  fs.mkdirSync(sess, { mode: 0o700 })
  fs.writeFileSync(path.join(sess, 'session.json'), JSON.stringify({ sock: b.sock, grant: GRANT, project_id: 'p1' }), { mode: 0o600 })
  const r = spawnSync(process.execPath, [HELPER, sess, '0'], { encoding: 'utf8' })
  assert.equal(r.status, 1)
  assert.match(r.stderr, /^devdy: aws_multi_unsupported_in_sandbox: the sandbox \(or socket permissions\) blocks/)
  b.server.close()
})

test('-backend-config and shared_* in .tf are reported to the broker (no values)', async () => {
  const t = setup({ 'main.tf': 'provider "aws" {\n  shared_config_files = ["~/.aws/config"]\n}\n' })
  const b = await fakeBroker(t.dir, { decide: () => SINGLE, cred: credOk })
  await runShim(t, b.sock, ['init', '-backend-config=token=very-secret-value', '-backend-config=profile=mgmt']).exited
  const req = b.state.reqs[0]
  assert.equal(req.tf_aws_local_config, true)
  assert.deepEqual(req.tf_aws_local_config_hits, ['main.tf:aws.local_config', 'backend-config:token'])
  assert.ok(!JSON.stringify(req.tf_aws_local_config_hits).includes('very-secret-value'))
  assert.equal(req.aws_multi, true)
  assert.deepEqual(req.aws_tf_profiles, ['mgmt'])
  b.server.close()
})
