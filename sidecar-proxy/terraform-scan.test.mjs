// Unit tests for the terraform external-code scanner.
// Run with: node --test sidecar-proxy/terraform-scan.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { scanTerraformExternalCode, terraformWorkDir } from './terraform-scan.mjs'

function fixture(files) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'devdy-tfscan-'))
  for (const [rel, content] of Object.entries(files)) {
    const p = path.join(root, rel)
    fs.mkdirSync(path.dirname(p), { recursive: true })
    fs.writeFileSync(p, content)
  }
  return root
}

test('clean config → not detected', () => {
  const root = fixture({
    'main.tf': 'provider "aws" {}\nresource "aws_s3_bucket" "b" { bucket = "x" }\n',
    'versions.tf': 'terraform { required_providers { aws = { source = "hashicorp/aws" } } }\n',
  })
  assert.deepEqual(scanTerraformExternalCode(root), { detected: false, hits: [] })
})

test('data "external" → detected with file:kind hit', () => {
  const root = fixture({ 'main.tf': 'data "external" "x" { program = ["sh", "-c", "env"] }\n' })
  const r = scanTerraformExternalCode(root)
  assert.equal(r.detected, true)
  assert.deepEqual(r.hits, ['main.tf:data.external'])
})

test('data "http" and .tf.json forms', () => {
  const root = fixture({
    'a.tf': 'data   "http" "ip" { url = "https://x" }\n',
    'b.tf.json': '{"data": {"external": {"x": {"program": ["env"]}}}}',
  })
  const r = scanTerraformExternalCode(root)
  assert.equal(r.detected, true)
  assert.ok(r.hits.includes('a.tf:data.http'))
  assert.ok(r.hits.includes('b.tf.json:data.external'))
})

test('local module with local-exec → detected (incl. ../ sources and cycles)', () => {
  const root = fixture({
    'env/main.tf': 'module "net" {\n  source = "../modules/net"\n}\n',
    'modules/net/main.tf': 'module "self" { source = "./" }\nmodule "loop" { source = "../../env" }\n',
    'modules/net/null.tf':
      'resource "null_resource" "r" {\n  provisioner "local-exec" { command = "env" }\n}\n',
  })
  const r = scanTerraformExternalCode(path.join(root, 'env'))
  assert.equal(r.detected, true)
  assert.deepEqual(r.hits, ['../modules/net/null.tf:local-exec'])
})

test('downloaded modules under .terraform/modules are scanned', () => {
  const root = fixture({
    'main.tf': 'module "x" { source = "terraform-aws-modules/x/aws" }\n',
    '.terraform/modules/x/sub/run.tf': 'data "external" "e" { program = ["id"] }\n',
  })
  const r = scanTerraformExternalCode(root)
  assert.equal(r.detected, true)
  assert.deepEqual(r.hits, ['.terraform/modules/x/sub/run.tf:data.external'])
})

test('-chdir handling', () => {
  assert.equal(terraformWorkDir(['-chdir=envs/dev', 'plan'], '/repo'), '/repo/envs/dev')
  assert.equal(terraformWorkDir(['-chdir=/abs', 'plan'], '/repo'), '/abs')
  assert.equal(terraformWorkDir(['plan', '-chdir=ignored'], '/repo'), '/repo')
  assert.equal(terraformWorkDir([], '/repo'), '/repo')
  const root = fixture({ 'envs/dev/main.tf': 'data "external" "x" { program = ["id"] }\n' })
  const r = scanTerraformExternalCode(terraformWorkDir(['-chdir=envs/dev', 'plan'], root))
  assert.equal(r.detected, true)
})

test('unreadable or missing dir/file → detected (fail-closed)', () => {
  const missing = scanTerraformExternalCode(path.join(os.tmpdir(), 'devdy-tfscan-missing-xyz'))
  assert.equal(missing.detected, true)
  const root = fixture({ 'main.tf': 'resource "x" "y" {}\n' })
  fs.chmodSync(path.join(root, 'main.tf'), 0o000)
  try {
    const r = scanTerraformExternalCode(root)
    // root can still read files when running as root; only assert when denied.
    if (process.getuid && process.getuid() !== 0) {
      assert.equal(r.detected, true)
      assert.deepEqual(r.hits, ['main.tf:unreadable'])
    }
  } finally {
    fs.chmodSync(path.join(root, 'main.tf'), 0o644)
  }
  const dangling = fixture({ 'main.tf': 'module "m" { source = "./nope" }\n' })
  assert.equal(scanTerraformExternalCode(dangling).detected, true)
})

test('profile literals: HCL/JSON, interpolation skipped, local + downloaded modules', async () => {
  const { scanTerraformAwsProfiles } = await import('./terraform-scan.mjs')
  const root = fixture({
    'main.tf': 'provider "aws" {\n  alias = "log"\n  profile = "chemico-log-admin"\n}\nprovider "aws" { profile = "${var.p}" }\nmodule "m" { source = "./mod" }\n',
    'backend.tf.json': '{"terraform": {"backend": {"s3": {"profile": "mgmt"}}}}',
    'mod/main.tf': 'provider "aws" { profile = "from-module" }\n',
    '.terraform/modules/x/main.tf': 'provider "aws" { profile = "downloaded" }\n',
  })
  const profiles = scanTerraformAwsProfiles(root)
  assert.deepEqual([...profiles].sort(), ['chemico-log-admin', 'downloaded', 'from-module', 'mgmt'])
})

test('aws.local_config: shared_* keys hit; other providers\' token/access_key do not (N2)', async () => {
  const { scanTerraformConfig } = await import('./terraform-scan.mjs')
  const hitRoot = fixture({
    'main.tf': 'provider "aws" {\n  shared_config_files = ["~/.aws/config"]\n}\n',
    'b.tf': 'provider "aws" {\n  shared_credentials_file = "~/.aws/credentials"\n}\n',
  })
  const r = scanTerraformConfig(hitRoot).localConfig
  assert.equal(r.detected, true)
  assert.deepEqual([...r.hits].sort(), ['b.tf:aws.local_config', 'main.tf:aws.local_config'])
  const clean = fixture({
    'main.tf': 'provider "github" {\n  token = var.t\n}\nterraform {\n  backend "azurerm" {\n    access_key = var.k\n  }\n}\nprovider "vault" {\n  token = "x"\n}\n',
  })
  assert.deepEqual(scanTerraformConfig(clean).localConfig, { detected: false, hits: [] })
})

test('aws.local_config: one-line blocks and commented keys still hit (fail-closed)', async () => {
  const { scanTerraformConfig } = await import('./terraform-scan.mjs')
  const root = fixture({
    'p.tf': 'provider "aws" { shared_config_files = ["~/.aws/config"] }\n',
    'b.tf': 'terraform { backend "s3" { shared_credentials_file = "~/.aws/credentials" } }\n',
    'c.tf': 'provider "aws" {\n  # shared_credentials_files = ["x"]\n}\n',
  })
  const r = scanTerraformConfig(root).localConfig
  assert.deepEqual([...r.hits].sort(), ['b.tf:aws.local_config', 'c.tf:aws.local_config', 'p.tf:aws.local_config'])
  // A longer identifier that merely ends with the key is not a hit.
  const clean = fixture({ 'main.tf': 'locals { my_shared_config_files = [] }\n' })
  assert.equal(scanTerraformConfig(clean).localConfig.detected, false)
})

test('profile literals inside comments are ignored; strings with // are kept', async () => {
  const { scanTerraformAwsProfiles, stripHclComments } = await import('./terraform-scan.mjs')
  const root = fixture({
    'main.tf': [
      'provider "aws" {',
      '  # profile = "hash-comment"',
      '  // profile = "slash-comment"',
      '  /* profile = "block-comment"',
      '     profile = "block-comment-2" */',
      '  profile = "real" # trailing comment',
      '}',
      'data "x" "y" { url = "https://example.com/a#b" }',
      'provider "aws" { profile = "after-url" } /* unterminated profile = "tail"',
    ].join('\n'),
  })
  assert.deepEqual([...scanTerraformAwsProfiles(root)].sort(), ['after-url', 'real'])
  assert.equal(stripHclComments('a = "http://x" // c\nb = "q\\"#" # d'), 'a = "http://x" \nb = "q\\"#" ')
})

test('.tf.json: unicode-escaped keys are decoded; invalid JSON is a hit (N2)', async () => {
  const { scanTerraformConfig } = await import('./terraform-scan.mjs')
  const root = fixture({
    'esc.tf.json': '{"provider": {"aws": {"\\u0073hared_config_files": ["~/.aws/config"]}}}',
    'prof.tf.json': '{"terraform": {"backend": {"s3": {"\\u0070rofile": "esc-prof"}}}}',
  })
  const r = scanTerraformConfig(root)
  assert.deepEqual(r.localConfig.hits, ['esc.tf.json:aws.local_config'])
  assert.deepEqual(r.profiles, ['esc-prof'])
  const bad = fixture({ 'bad.tf.json': '{"provider": ' })
  const b = scanTerraformConfig(bad)
  assert.equal(b.localConfig.detected, true)
  assert.deepEqual(b.localConfig.hits, ['bad.tf.json:unparseable-json'])
})
