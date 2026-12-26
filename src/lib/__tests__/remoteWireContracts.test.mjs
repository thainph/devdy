// Contract tests for the web-parity wire (controller/protocol.ts ↔ the Host's
// serde in src-tauri/src/remote). The JSON frames below are exactly what the
// Rust tests `project_file_list_wire_shape` (remote/forwarder.rs) and
// `snapshot_stream_payload_wire_shape` (remote/settings_mirror.rs) pin, so a
// change on either side fails one of the two.
// Run: node --test src/lib/__tests__/remoteWireContracts.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { hostErrorKey } from '../controllerHostErrors.ts'
import {
  fsCreateDirCmd,
  fsCreateFileCmd,
  fsDeleteCmd,
  fsRenameCmd,
  parseStreamPayload,
  projectToggleSetCmd,
  settingsSetClaudeAutoBalanceCmd,
  settingsSetCodexAutoBalanceCmd,
  settingsSetDefaultClaudeAccountCmd,
  settingsSetDefaultCodexAccountCmd,
  settingsSetDefaultEngineCmd,
  settingsSetEngineModelCmd,
  settingsSnapshotCmd,
} from '../../controller/protocol.ts'

const root = new URL('../../../', import.meta.url)
const read = (p) => readFileSync(new URL(p, root), 'utf8')

test('project_file_list: dirs + file_git_status as the Host serializes them', () => {
  const p = parseStreamPayload({
    kind: 'project_file_list',
    run_id: 'r1',
    files: ['src/a.ts', 'README.md'],
    dirs: ['src', 'empty'],
    file_git_status: { 'src/a.ts': 'M' },
  })
  assert.deepEqual(p, {
    kind: 'project_file_list',
    run_id: 'r1',
    files: ['src/a.ts', 'README.md'],
    dirs: ['src', 'empty'],
    file_git_status: { 'src/a.ts': 'M' },
  })
})

test('project_file_list: a clean tree / older Host has no map; unknown letters are dropped', () => {
  const clean = parseStreamPayload({ kind: 'project_file_list', run_id: 'r1', files: [] })
  assert.equal(clean.file_git_status, undefined)
  const odd = parseStreamPayload({
    kind: 'project_file_list', run_id: 'r1', files: ['a', 'tmp/'], file_git_status: { a: 'X', 'tmp/': '?' },
  })
  assert.deepEqual(odd.file_git_status, { 'tmp/': '?' })
})

test('project_file_list: dirs field carries empty dirs; absent on older Hosts', () => {
  // Older Host — no dirs field
  const old = parseStreamPayload({ kind: 'project_file_list', run_id: 'r1', files: ['src/a.ts'] })
  assert.equal(old.dirs, undefined)

  // New Host — includes empty dir
  const p = parseStreamPayload({
    kind: 'project_file_list',
    run_id: 'r1',
    files: ['src/auth/login.ts'],
    dirs: ['src', 'src/auth', 'src/empty-dir'],
  })
  assert.deepEqual(p.dirs, ['src', 'src/auth', 'src/empty-dir'])

  // Non-string entries are filtered out
  const messy = parseStreamPayload({
    kind: 'project_file_list', run_id: 'r1', files: [],
    dirs: ['good-dir', 42, null, 'another'],
  })
  assert.deepEqual(messy.dirs, ['good-dir', 'another'])

  // Empty dirs array → field absent (no empty arrays in the parsed type)
  const empty = parseStreamPayload({ kind: 'project_file_list', run_id: 'r1', files: [], dirs: [] })
  assert.equal(empty.dirs, undefined)
})

test('fs_* commands carry project_id + path, rename from/to (CmdPayload fields)', () => {
  assert.deepEqual(fsCreateFileCmd('p1', 'src/new.ts'), { kind: 'cmd', action: 'fs_create_file', project_id: 'p1', path: 'src/new.ts' })
  assert.deepEqual(fsCreateDirCmd('p1', 'src/dir'), { kind: 'cmd', action: 'fs_create_dir', project_id: 'p1', path: 'src/dir' })
  assert.deepEqual(fsRenameCmd('p1', 'src/a.ts', 'src/b.ts'), { kind: 'cmd', action: 'fs_rename', project_id: 'p1', from: 'src/a.ts', to: 'src/b.ts' })
  assert.deepEqual(fsDeleteCmd('p1', 'src/a.ts'), { kind: 'cmd', action: 'fs_delete', project_id: 'p1', path: 'src/a.ts' })
})

test('fs_* commands carry a client_msg_id when given (the Host claims it once)', () => {
  assert.equal(fsCreateFileCmd('p1', 'a', 'm1').client_msg_id, 'm1')
  assert.equal(fsCreateDirCmd('p1', 'a', 'm2').client_msg_id, 'm2')
  assert.equal(fsRenameCmd('p1', 'a', 'b', 'm3').client_msg_id, 'm3')
  assert.equal(fsDeleteCmd('p1', 'a', 'm4').client_msg_id, 'm4')
  assert.equal('client_msg_id' in fsDeleteCmd('p1', 'a', ''), false)
  // The Host's claim (remote/file_ops.rs `claim_key`) reads exactly this field.
  assert.match(read('src-tauri/src/remote/file_ops.rs'), /cmd\s*\.client_msg_id\s*\.as_deref\(\)/)
})

test('fs_* ack error codes have a message in both locales', () => {
  const codes = read('src-tauri/src/remote/file_ops.rs').match(/const ERR_\w+: &str = "([a-z_]+)"/g).map((l) => l.match(/"(.+)"/)[1])
  assert.deepEqual(codes.sort(), ['exists', 'io_error', 'not_found', 'path_outside_project', 'protected_path'])
  // The generic error mapper knows the new code too.
  assert.equal(hostErrorKey('protected_path'), 'controller.errors.protectedPath')
  for (const lang of ['en', 'vi']) {
    const errors = JSON.parse(read(`src/i18n/locales/${lang}/remoteRun.json`)).files.errors
    for (const c of codes) assert.ok(errors[c], `${lang}: remoteRun.files.errors.${c}`)
  }
})

test('settings_snapshot: parses the Host frame as serialized', () => {
  const p = parseStreamPayload({
    kind: 'settings_snapshot',
    github_accounts: [{ id: 'gh1', label: 'Work', detail: 'octocat', is_default: false }],
    gitlab_accounts: [],
    aws_accounts: [{ id: 'a1', label: 'prod', is_default: false }],
    azure_accounts: [],
    cloudflare_accounts: [{ id: 'f1', label: 'edge', detail: 'Acme', is_default: false }],
    google_accounts: [],
    claude_accounts: [
      { id: 'c1', label: 'Personal', is_default: true, usage_pct: 42.5 },
      { id: 'c2', label: 'Team', is_default: false },
    ],
    claude_auto_balance: true,
    codex_accounts: [{ id: 'cx1', label: 'ChatGPT', is_default: true, usage_pct: 30.0, status: 'ready', email: 'user@openai.com', plan_type: 'plus' }],
    codex_auto_balance: false,
    default_engine: 'codex',
    claude_model: '',
    codex_model: 'gpt-5-codex',
    inbox: { enabled: true },
    slack_customers: { count: 3 },
  })
  assert.deepEqual(p, {
    kind: 'settings_snapshot',
    github_accounts: [{ id: 'gh1', label: 'Work', detail: 'octocat', is_default: false }],
    gitlab_accounts: [],
    aws_accounts: [{ id: 'a1', label: 'prod', detail: null, is_default: false }],
    azure_accounts: [],
    cloudflare_accounts: [{ id: 'f1', label: 'edge', detail: 'Acme', is_default: false }],
    google_accounts: [],
    claude_accounts: [
      { id: 'c1', label: 'Personal', is_default: true, usage_pct: 42.5 },
      { id: 'c2', label: 'Team', is_default: false, usage_pct: null },
    ],
    claude_auto_balance: true,
    codex_accounts: [{ id: 'cx1', label: 'ChatGPT', is_default: true, usage_pct: 30, status: 'ready', email: 'user@openai.com', plan: 'plus' }],
    codex_auto_balance: false,
    default_engine: 'codex',
    claude_model: '',
    codex_model: 'gpt-5-codex',
    inbox: { enabled: true },
    slack_customers: { count: 3 },
    slack_accounts: null,
  })
})

test('settings_snapshot: slack_accounts keeps valid rows only; absent = not said', () => {
  const parse = (slack_accounts) => parseStreamPayload({ kind: 'settings_snapshot', slack_accounts }).slack_accounts
  assert.equal(parse(undefined), null)
  assert.equal(parse('x'), null)
  assert.deepEqual(parse([]), [])
  assert.deepEqual(
    parse([
      { id: 's1', team_name: 'Acme', host: 'acme.slack.com', user_name: 'alice', is_bot: true, verified: true, missing_scopes: ['files:read', 7], token: 'never' },
      { id: 's2' },
      { team_name: 'no id' },
      null,
    ]),
    [
      { id: 's1', teamName: 'Acme', host: 'acme.slack.com', userName: 'alice', isBot: true, verified: true, missingScopes: ['files:read'] },
      { id: 's2', teamName: null, host: null, userName: null, isBot: null, verified: false, missingScopes: null },
    ],
  )
})

test('settings_* commands use the CmdPayload fields the Host reads', () => {
  assert.deepEqual(settingsSnapshotCmd(), { kind: 'cmd', action: 'settings_snapshot' })
  assert.deepEqual(settingsSetDefaultEngineCmd('codex'), { kind: 'cmd', action: 'settings_set_default_engine', engine: 'codex' })
  assert.deepEqual(settingsSetEngineModelCmd('claude', ''), { kind: 'cmd', action: 'settings_set_engine_model', engine: 'claude', model: '' })
  // The Host reads `item_id` (not `claude_account_id`).
  assert.deepEqual(settingsSetDefaultClaudeAccountCmd('c2'), { kind: 'cmd', action: 'settings_set_default_claude_account', item_id: 'c2' })
  assert.deepEqual(settingsSetClaudeAutoBalanceCmd(false), { kind: 'cmd', action: 'settings_set_claude_auto_balance', enabled: false })
  assert.deepEqual(settingsSetDefaultCodexAccountCmd('cx1'), { kind: 'cmd', action: 'settings_set_default_codex_account', item_id: 'cx1' })
  assert.deepEqual(settingsSetCodexAutoBalanceCmd(true), { kind: 'cmd', action: 'settings_set_codex_auto_balance', enabled: true })
})

test('project_toggles: builtin_google is optional; its switch has no item_id', () => {
  const base = { kind: 'project_toggles', project_id: 'p1', mcp_servers: [], skills: [], rules: [], builtin_devdy: { enabled: true, global: true } }
  assert.equal(parseStreamPayload(base).builtin_google, undefined)
  const p = parseStreamPayload({ ...base, builtin_google: { enabled: false, global: true } })
  assert.deepEqual(p.builtin_google, { enabled: false, global: true })
  const cmd = projectToggleSetCmd('p1', 'builtin_mcp_google', 'x', true)
  assert.equal(cmd.toggle_kind, 'builtin_mcp_google')
  assert.equal(cmd.item_id, undefined)
})

test('every web action is allow-listed and the HostFeature union matches HOST_FEATURES', () => {
  const ts = read('src/controller/protocol.ts')
  const command = read('src-tauri/src/remote/command.rs')
  const protocol = read('src-tauri/src/remote/protocol.rs')
  const quoted = (s) => new Set([...s.matchAll(/["']([a-z0-9_]+)["']/g)].map((m) => m[1]))
  const block = (s, start, end) => s.slice(s.indexOf(start), s.indexOf(end, s.indexOf(start)))

  const allow = quoted(block(command, 'pub const ALLOW_LIST', '];'))
  const actions = new Set([...ts.matchAll(/action: '([a-z0-9_]+)'/g)].map((m) => m[1]))
  assert.deepEqual([...actions].filter((a) => !allow.has(a)), [])

  const consts = Object.fromEntries([...protocol.matchAll(/pub const (FEATURE_[A-Z0-9_]+): &str = "([a-z0-9_]+)"/g)].map((m) => [m[1], m[2]]))
  const hostBlock = block(protocol, 'pub const HOST_FEATURES', '];')
  const host = new Set([...quoted(hostBlock), ...[...hostBlock.matchAll(/(FEATURE_[A-Z0-9_]+)/g)].map((m) => consts[m[1]]).filter(Boolean)])
  const web = quoted(block(ts, 'export type HostFeature =', '\n\n'))
  assert.deepEqual([...web].filter((f) => !host.has(f)).sort(), [])
  assert.deepEqual([...host].filter((f) => !web.has(f)).sort(), [])
})
