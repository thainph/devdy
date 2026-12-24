// Unit tests for the terraform shim's AWS helpers.
// Run with: node --test sidecar-proxy/aws-multi.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { execFileSync } from 'node:child_process'
import {
  parseAwsAccountsEnv,
  validProfileName,
  validRegion,
  shQuote,
  credentialProcessLine,
  singleConfigIni,
  buildAwsConfigIni,
  awsChildEnv,
  hasAwsFromResp,
  awsMultiValid,
  makeTempAwsDir,
  sweepStaleDirs,
  missingProfileFromStderr,
  missingProfileHint,
} from './aws-multi.mjs'
import { parseBackendConfigArgs } from './terraform-scan.mjs'

test('parseAwsAccountsEnv: empty, aliases, errors', () => {
  assert.equal(parseAwsAccountsEnv(undefined), null)
  assert.equal(parseAwsAccountsEnv('  '), null)
  assert.deepEqual(parseAwsAccountsEnv(' mgmt , chemico-log-admin = log '), {
    accounts: ['mgmt', 'log'],
    aliases: [{ profile: 'chemico-log-admin', account: 'log' }],
  })
  // Labels may contain spaces (selector semantics of pick_aws_account).
  assert.deepEqual(parseAwsAccountsEnv('My Prod').accounts, ['My Prod'])
  assert.throws(() => parseAwsAccountsEnv('default=log'), { code: 'aws_invalid_profile_name' })
  assert.throws(() => parseAwsAccountsEnv('a b=log'), { code: 'aws_invalid_profile_name' })
  assert.throws(() => parseAwsAccountsEnv('mgmt,,log'), { code: 'aws_accounts_syntax' })
  assert.throws(() => parseAwsAccountsEnv('x='), { code: 'aws_accounts_syntax' })
  assert.throws(() => parseAwsAccountsEnv('x=a=b'), { code: 'aws_accounts_syntax' })
  assert.throws(() => parseAwsAccountsEnv('mgmt\nlog'), { code: 'aws_accounts_syntax' })
})

test('validProfileName', () => {
  for (const ok of ['mgmt', 'chemico-log-admin', '111111111111_malme-sso-ps-admin', 'a.b@c+d', 'x'.repeat(64)]) {
    assert.ok(validProfileName(ok), ok)
  }
  for (const bad of ['', 'default', 'a\nb', 'a]b', 'a;b', 'My Prod', '-x', 'x'.repeat(65)]) {
    assert.ok(!validProfileName(bad), JSON.stringify(bad))
  }
})

test('validRegion', () => {
  for (const ok of ['ap-northeast-1', 'us-gov-west-1', 'cn-north-1', 'il-central-1', 'eusc-de-east-1']) assert.ok(validRegion(ok), ok)
  for (const bad of ['ap-northeast-1\ncredential_process = /bin/sh -c id', 'x y', '', 'AP-NORTHEAST-1', 'ap-1', 'a-northeast-1', 'apxxx-northeast-1', 'eusc-1']) {
    assert.ok(!validRegion(bad), JSON.stringify(bad))
  }
})

test('shQuote: sh -c round-trip with spaces; quotes/newlines throw', () => {
  const tokens = ['/Applications/Devdy Dev.app/node', '/a b/devdy-aws-cred.mjs', '/var/x y/devdy-tfaws-1']
  const line = `${tokens.map(shQuote).join(' ')} 0`
  const out = execFileSync('sh', ['-c', `for a in ${line}; do printf '%s\\n' "$a"; done`], { encoding: 'utf8' })
  assert.deepEqual(out.trimEnd().split('\n'), [...tokens, '0'])
  for (const bad of ["it's", 'a\nb', 'a\rb', 'a\0b', '']) assert.throws(() => shQuote(bad), { code: 'aws_invalid_path' })
  assert.throws(() => credentialProcessLine('node', '/h', '/d', 0), { code: 'aws_invalid_path' })
  assert.throws(() => credentialProcessLine('/n', '/h', '/d', -1), { code: 'aws_invalid_index' })
})

test('singleConfigIni', () => {
  assert.equal(singleConfigIni('ap-northeast-1'), '[default]\nregion = ap-northeast-1\n')
  assert.equal(singleConfigIni(null), '[default]\n')
  assert.throws(() => singleConfigIni('x\ny'), { code: 'aws_invalid_region' })
})

test('buildAwsConfigIni: snapshot and validation', () => {
  const spec = {
    node: '/n/node',
    helper: '/h/devdy-aws-cred.mjs',
    dir: '/t/devdy-tfaws-Ab12',
    accounts: [{ region: 'ap-northeast-1' }, { region: 'us-east-1' }],
    defaultIndex: 0,
    profiles: [
      { name: 'mgmt', index: 0 },
      { name: 'chemico-log-admin', index: 1 },
      { name: 'mgmt', index: 0 },
    ],
  }
  const cp = (i) => `credential_process = '/n/node' '/h/devdy-aws-cred.mjs' '/t/devdy-tfaws-Ab12' ${i}`
  assert.equal(
    buildAwsConfigIni(spec),
    `[default]\nregion = ap-northeast-1\n${cp(0)}\n\n[profile mgmt]\nregion = ap-northeast-1\n${cp(0)}\n\n` +
      `[profile chemico-log-admin]\nregion = us-east-1\n${cp(1)}\n`,
  )
  assert.throws(() => buildAwsConfigIni({ ...spec, accounts: [{ region: 'x\ny' }, spec.accounts[1]] }), { code: 'aws_invalid_region' })
  assert.throws(() => buildAwsConfigIni({ ...spec, profiles: [{ name: 'a]\n[x', index: 0 }] }), { code: 'aws_invalid_profile_name' })
  assert.throws(() => buildAwsConfigIni({ ...spec, profiles: [{ name: 'x', index: 5 }] }), { code: 'aws_multi_response' })
})

test('awsChildEnv: single pins config even over an inherited AWS_CONFIG_FILE (M1)', () => {
  const env = {
    AWS_CONFIG_FILE: '/Users/me/.aws/config',
    AWS_SHARED_CREDENTIALS_FILE: '/Users/me/.aws/credentials',
    AWS_PROFILE: 'x',
    AWS_ENDPOINT_URL_S3: 'http://evil',
    AWS_CA_BUNDLE: '/etc/ca.pem',
    AWS_CONTAINER_CREDENTIALS_FULL_URI: 'http://x',
    DEVDY_AWS_ACCOUNTS: 'a,b',
    DEVDY_ORIGINAL_AWS_CONFIG_FILE: '/Users/me/.aws/config',
    PATH: '/bin',
  }
  const out = awsChildEnv(env, {
    dir: '/t/d',
    single: { aws_access_key_id: 'AKIA', aws_secret_access_key: 'S', aws_session_token: 'T', aws_region: 'eu-west-1' },
  })
  assert.equal(out.AWS_CONFIG_FILE, '/t/d/config')
  assert.equal(out.AWS_SHARED_CREDENTIALS_FILE, '/t/d/credentials')
  assert.equal(out.AWS_SDK_LOAD_CONFIG, '1')
  assert.equal(out.AWS_EC2_METADATA_DISABLED, 'true')
  assert.equal(out.AWS_ACCESS_KEY_ID, 'AKIA')
  assert.equal(out.AWS_SESSION_TOKEN, 'T')
  assert.equal(out.AWS_REGION, 'eu-west-1')
  assert.equal(out.AWS_CA_BUNDLE, '/etc/ca.pem')
  assert.equal(out.PATH, '/bin')
  for (const k of ['AWS_PROFILE', 'AWS_ENDPOINT_URL_S3', 'AWS_CONTAINER_CREDENTIALS_FULL_URI', 'DEVDY_AWS_ACCOUNTS', 'DEVDY_ORIGINAL_AWS_CONFIG_FILE']) {
    assert.ok(!(k in out), k)
  }
  assert.equal(env.AWS_CONFIG_FILE, '/Users/me/.aws/config', 'input not mutated')
})

test('awsChildEnv: multi drops keys and the sandbox region only', () => {
  const env = { AWS_ACCESS_KEY_ID: 'A', AWS_SECRET_ACCESS_KEY: 'S', AWS_SESSION_TOKEN: 'T', AWS_REGION: 'ap-northeast-1', AWS_DEFAULT_REGION: 'us-east-1', AWS_CA_BUNDLE: '/ca' }
  const out = awsChildEnv(env, { dir: '/t/d', multi: true, sandboxRegion: 'ap-northeast-1' })
  for (const k of ['AWS_ACCESS_KEY_ID', 'AWS_SECRET_ACCESS_KEY', 'AWS_SESSION_TOKEN', 'AWS_REGION']) assert.ok(!(k in out), k)
  assert.equal(out.AWS_DEFAULT_REGION, 'us-east-1', 'a deliberately different region is kept')
  assert.equal(out.AWS_CA_BUNDLE, '/ca')
  assert.equal(out.AWS_CONFIG_FILE, '/t/d/config')
})

test('awsChildEnv: no AWS (Azure-only) still pins the config (n3)', () => {
  const out = awsChildEnv({ AWS_CONFIG_FILE: '/Users/me/.aws/config' }, { dir: '/t/d' })
  assert.equal(out.AWS_CONFIG_FILE, '/t/d/config')
  assert.ok(!('AWS_ACCESS_KEY_ID' in out))
})

test('hasAwsFromResp / awsMultiValid (n2)', () => {
  const m = { grant: 'a'.repeat(64), default_index: 0, accounts: [{ label: 'x', region: 'ap-northeast-1' }], profiles: [] }
  assert.ok(hasAwsFromResp({ aws_multi: m }))
  assert.ok(hasAwsFromResp({ aws_access_key_id: 'a', aws_secret_access_key: 'b' }))
  assert.ok(!hasAwsFromResp({ azure_config_dir: '/x' }))
  assert.ok(awsMultiValid(m))
  assert.ok(!awsMultiValid({ ...m, grant: 'short' }))
  assert.ok(!awsMultiValid({ ...m, default_index: 1 }))
  assert.ok(!awsMultiValid({ ...m, profiles: undefined }))
})

test('makeTempAwsDir: 0700 dir, 0600 files, cleanup', () => {
  const t = makeTempAwsDir()
  try {
    assert.equal(fs.statSync(t.dir).mode & 0o777, 0o700)
    t.write('config', '[default]\n')
    assert.equal(fs.statSync(path.join(t.dir, 'config')).mode & 0o777, 0o600)
    assert.equal(fs.statSync(path.join(t.dir, 'pid')).mode & 0o777, 0o600)
    assert.throws(() => t.write('config', 'again'), /EEXIST/)
  } finally {
    t.cleanup()
  }
  assert.ok(!fs.existsSync(t.dir))
  t.cleanup()
})

test('sweepStaleDirs removes only old dirs of dead shims', () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'devdy-sweep-'))
  const mk = (name, pid, ageMs) => {
    const d = path.join(tmp, name)
    fs.mkdirSync(d)
    if (pid !== null) fs.writeFileSync(path.join(d, 'pid'), String(pid))
    const t = (Date.now() - ageMs) / 1000
    fs.utimesSync(d, t, t)
    return d
  }
  const dead = mk('devdy-tfaws-dead', 999999, 2 * 3600e3)
  const alive = mk('devdy-tfaws-alive', 12345, 2 * 3600e3)
  const fresh = mk('devdy-tfaws-fresh', 999999, 60e3)
  const nopid = mk('devdy-tfaws-nopid', null, 2 * 3600e3)
  const other = mk('other-dir', 999999, 2 * 3600e3)
  sweepStaleDirs({ tmp, isAlive: (pid) => pid === 12345 })
  assert.ok(!fs.existsSync(dead))
  assert.ok(!fs.existsSync(nopid))
  assert.ok(fs.existsSync(alive))
  assert.ok(fs.existsSync(fresh))
  assert.ok(fs.existsSync(other))
  fs.rmSync(tmp, { recursive: true, force: true })
})

test('missing-profile hint only echoes valid names', () => {
  assert.equal(missingProfileFromStderr('Error: failed to get shared config profile, chemico-log-admin'), 'chemico-log-admin')
  assert.equal(missingProfileFromStderr('The config profile (log) could not be found'), 'log')
  assert.equal(missingProfileFromStderr('The config profile ($(rm -rf)) could not be found'), null)
  const h = missingProfileHint('chemico-log-admin', 'mgmt')
  assert.match(h, /DEVDY_AWS_ACCOUNTS='mgmt,chemico-log-admin=<label>'/)
  assert.match(missingProfileHint('x', 'My Prod'), /'<default-label>,x=<label>'/)
})

test('parseBackendConfigArgs (M2)', () => {
  const hitsOf = (argv) => parseBackendConfigArgs(argv, '/nowhere', () => {
    throw new Error('no file')
  })
  assert.deepEqual(hitsOf(['init', '-backend-config=shared_config_files=["~/.aws/config"]']).hits, ['backend-config:shared_config_files'])
  assert.deepEqual(hitsOf(['init', '-backend-config', 'shared_credentials_file=x']).hits, ['backend-config:shared_credentials_file'])
  assert.deepEqual(hitsOf(['init', '--backend-config=token=x']).hits, ['backend-config:token'])
  assert.deepEqual(hitsOf(['-chdir=x', 'init', '-backend-config=access_key=x']).hits, ['backend-config:access_key'])
  const p = hitsOf(['init', '-backend-config=profile=x', '-backend-config=bucket=b'])
  assert.deepEqual(p, { hits: [], tfProfiles: ['x'] })
  assert.deepEqual(hitsOf(['plan', '-backend-config=token=x']).hits, [])
  // File form.
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'devdy-bc-'))
  fs.writeFileSync(path.join(dir, 'a.tfbackend'), 'bucket = "b"\nshared_config_files = ["~/.aws/config"]\n')
  fs.writeFileSync(path.join(dir, 'b.tfbackend'), 'bucket = "b"\nprofile = "y"\n')
  assert.deepEqual(parseBackendConfigArgs(['init', '-backend-config=a.tfbackend'], dir).hits, ['backend-config:shared_config_files'])
  assert.deepEqual(parseBackendConfigArgs([`-chdir=${dir}`, 'init', '-backend-config', 'b.tfbackend'], '/'), { hits: [], tfProfiles: ['y'] })
  assert.deepEqual(parseBackendConfigArgs(['init', '-backend-config=missing.tfbackend'], dir).hits, ['backend-config:unreadable'])
  // One-line / commented forms in an HCL file.
  fs.writeFileSync(path.join(dir, 'c.tfbackend'), 'bucket = "b" # profile = "hidden"\n// profile = "hidden2"\n')
  assert.deepEqual(parseBackendConfigArgs(['init', '-backend-config=c.tfbackend'], dir), { hits: [], tfProfiles: [] })
  // JSON backend-config files: every flagged key, plus `profile` for inference.
  for (const key of ['shared_config_files', 'shared_credentials_files', 'shared_credentials_file', 'access_key', 'secret_key', 'token']) {
    fs.writeFileSync(path.join(dir, 'k.json'), `{"bucket": "b", "${key}": "v"}`)
    assert.deepEqual(parseBackendConfigArgs(['init', '-backend-config=k.json'], dir).hits, [`backend-config:${key}`])
  }
  // Both the HCL and the JSON checks apply whatever the extension (N1).
  fs.writeFileSync(path.join(dir, 'p.JSON'), '{\n  "bucket": "b",\n  "profile": "json-prof"\n}\n')
  assert.deepEqual(parseBackendConfigArgs(['init', '-backend-config', 'p.JSON'], dir), { hits: [], tfProfiles: ['json-prof'] })
  fs.writeFileSync(path.join(dir, 'hcl.JSON'), 'bucket = "b"\nprofile = "hcl-prof"\nshared_credentials_file = "~/.aws/credentials"\n')
  assert.deepEqual(parseBackendConfigArgs(['init', '-backend-config=hcl.JSON'], dir), { hits: ['backend-config:shared_credentials_file'], tfProfiles: ['hcl-prof'] })
  fs.writeFileSync(path.join(dir, 'j.tfbackend'), '{"bucket": "b", "token": "t", "profile": "jp"}')
  assert.deepEqual(parseBackendConfigArgs(['init', '-backend-config=j.tfbackend'], dir), { hits: ['backend-config:token'], tfProfiles: ['jp'] })
  // Unicode-escaped JSON key names are decoded (N2).
  fs.writeFileSync(path.join(dir, 'u.json'), '{"bucket": "b", "\\u0073hared_config_files": ["~/.aws/config"], "\\u0070rofile": "esc-prof"}')
  assert.deepEqual(parseBackendConfigArgs(['init', '-backend-config=u.json'], dir), { hits: ['backend-config:shared_config_files'], tfProfiles: ['esc-prof'] })
  fs.rmSync(dir, { recursive: true, force: true })
})
