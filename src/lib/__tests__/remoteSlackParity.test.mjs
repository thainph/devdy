// Unit tests for the web Slack pane's desktop parity (host features
// `slack_parity` / `slack_files`, client flag `slack_live`): the new frames
// and commands (controller/protocol.ts), the store's search / live updates /
// delete / translation / customers / images (controller/slackStore.ts), the
// wire → component mapping (controller/desktop/sources/slack.ts) and the pure
// helpers (lib/remoteDesktop/slackWeb.ts).
// Run: node --test src/lib/__tests__/remoteSlackParity.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  CLIENT_FEATURES,
  FEATURE_SLACK_LIVE,
  parseStreamPayload,
  slackCustomerCmd,
  slackFileGetCmd,
  slackReplyTranslateCmd,
  slackThreadDeleteCmd,
  slackThreadsListCmd,
  toSlackThreadDetail,
} from '../../controller/protocol.ts'
import { createSlackStore } from '../../controller/slackStore.ts'
import { fetchableImages, mapProgress, mapThreadSummary, mapThreadView } from '../../controller/desktop/sources/slack.ts'
import { matchesSlackQuery, slackRefusal, webImageSrc } from '../remoteDesktop/slackWeb.ts'

const row = (over = {}) => ({
  id: 't1',
  title: 'Login error',
  workspace: 'Acme',
  channel: 'general',
  preview: 'Cannot log in',
  fetch_status: 'ready',
  new_count: 0,
  reply_count: 1,
  updated_at: '2026-12-01T00:00:00Z',
  ...over,
})

/** A store over a fake connection: `sent` collects commands, `ack(i, ok, reason)` answers one. */
function harness() {
  const sent = []
  const store = createSlackStore(
    (cmd, onAck) => {
      sent.push({ cmd, onAck })
      return true
    },
    (reason) => `sentence:${reason}`,
  )
  const ack = (i, accepted, reason = null, runId = null, itemId = null) => sent[i].onAck?.(accepted, reason, runId, itemId)
  return { store, sent, ack }
}

test('commands carry the search, the delete, the translation id and the customer user', () => {
  assert.deepEqual(slackThreadsListCmd(), { kind: 'cmd', action: 'slack_threads_list' })
  assert.deepEqual(slackThreadsListCmd('  '), { kind: 'cmd', action: 'slack_threads_list' })
  assert.equal(slackThreadsListCmd(' bug ').query, 'bug')
  assert.deepEqual(slackThreadDeleteCmd('t1'), { kind: 'cmd', action: 'slack_thread_delete', item_id: 't1' })
  assert.deepEqual(slackReplyTranslateCmd('xin chào', 'm1'), {
    kind: 'cmd',
    action: 'slack_reply_translate',
    text: 'xin chào',
    client_msg_id: 'm1',
  })
  assert.equal(slackCustomerCmd(true, 't1', 'U1').action, 'slack_customer_mark')
  assert.equal(slackCustomerCmd(false, 't1', 'U1').user_id, 'U1')
  assert.equal(slackFileGetCmd('f1').item_id, 'f1')
  assert.ok(CLIENT_FEATURES.includes(FEATURE_SLACK_LIVE))
})

test('new frames parse; malformed ones are dropped', () => {
  const p = parseStreamPayload({
    kind: 'slack_thread_progress',
    progress: { id: 't1', status: 'fetching', phase: 'files', done: 3, total: 8 },
  })
  assert.deepEqual(p.progress, { id: 't1', status: 'fetching', phase: 'files', done: 3, total: 8, error_code: null })
  assert.equal(parseStreamPayload({ kind: 'slack_thread_progress', progress: { id: 1 } }), null)
  assert.deepEqual(parseStreamPayload({ kind: 'slack_thread_removed', id: 't1' }), { kind: 'slack_thread_removed', id: 't1' })
  assert.equal(parseStreamPayload({ kind: 'slack_token_status', state: 'weird' }), null)
  assert.deepEqual(parseStreamPayload({ kind: 'slack_customers', customers: [{ team_id: 'T', user_id: 'U' }, { x: 1 }] }).customers, [
    { team_id: 'T', user_id: 'U' },
  ])
  const list = parseStreamPayload({ kind: 'slack_thread_list', threads: [row()], query: 'bug' })
  assert.equal(list.query, 'bug')
  assert.equal(parseStreamPayload({ kind: 'slack_thread_list', threads: [] }).query, null)
})

test('richer summary / message / file fields parse with older-Host defaults', () => {
  const d = toSlackThreadDetail({
    ...row({
      fetch_status: 'error',
      fetch_error_code: 'no_token',
      fetch_error: 'no token',
      warnings: ['files_partial'],
      legacy: true,
      linked_run_count: 2,
      workspace_domain: 'acme.slack.com',
      team_id: 'T1',
    }),
    legacy_content: '# old',
    messages: [
      {
        ts: '1.1',
        author_name: 'A',
        text: 'hi',
        posted_at: 'x',
        translate_status: 'error',
        translate_error: 'boom',
        reactions: [{ name: 'tada', count: 2 }, { name: 1 }],
        files: [{ name: 'a.png', size: 9, id: 'f1', is_image: true, download_status: 'done', width: 4, height: 2 }],
      },
    ],
  })
  assert.equal(d.fetch_error_code, 'no_token')
  assert.deepEqual(d.warnings, ['files_partial'])
  assert.equal(d.linked_run_count, 2)
  assert.equal(d.legacy_content, '# old')
  assert.deepEqual(d.messages[0].reactions, [{ name: 'tada', count: 2 }])
  assert.equal(d.messages[0].files[0].id, 'f1')

  const old = toSlackThreadDetail({ ...row(), messages: [{ ts: '1', text: 'x', files: [{ name: 'b', size: 1 }] }] })
  assert.deepEqual(old.warnings, [])
  assert.equal(old.legacy, false)
  assert.equal(old.messages[0].translate_status, null)
  assert.equal(old.messages[0].files[0].is_image, false)
})

test('mapping wires the error / warning / legacy / domain / linked count fields', () => {
  const d = toSlackThreadDetail({
    ...row({ fetch_status: 'error', fetch_error_code: 'invalid_auth', warnings: ['w'], legacy: true, linked_run_count: 3, workspace_domain: 'acme.slack.com', team_id: 'T1' }),
    legacy_content: 'old',
    messages: [
      { ts: '1', author_name: 'A', text: 'same', posted_at: 'x', translate_status: 'done' },
      { ts: '2', author_name: 'A', text: 'raw', posted_at: 'x', translate_status: 'error', translate_error: 'e', reactions: [{ name: 'tada', count: 1 }] },
      { ts: '3', author_name: 'A', text: 'vi', text_original: 'ja', posted_at: 'x' },
      {
        ts: '4',
        author_name: 'A',
        text: 'img',
        posted_at: 'x',
        files: [
          { name: 'a.png', size: 9, id: 'f1', is_image: true, download_status: 'done' },
          { name: 'b.zip', size: 9, id: 'f2', download_status: 'too_large' },
        ],
      },
    ],
  })
  const s = mapThreadSummary(d)
  assert.equal(s.fetchErrorCode, 'invalid_auth')
  assert.deepEqual(s.warnings, ['w'])
  assert.equal(s.legacy, true)
  assert.equal(s.linkedRunCount, 3)
  assert.equal(s.workspaceDomain, 'acme.slack.com')
  assert.equal(s.teamId, 'T1')

  const v = mapThreadView(d)
  // Translated to the same text: no "Not translated" tag.
  assert.equal(v.messages[0].textVi, 'same')
  assert.equal(v.messages[1].translateStatus, 'error')
  assert.equal(v.messages[1].translateError, 'e')
  assert.equal(v.messages[1].textVi, null)
  assert.deepEqual(v.messages[1].reactions, [{ name: 'tada', count: 1 }])
  assert.equal(v.messages[2].textVi, 'vi')
  assert.equal(v.messages[2].textRaw, 'ja')
  assert.equal(v.legacyContent, 'old')
  assert.deepEqual(v.messages[3].fileIds, ['f1', 'f2'])
  // An image shows once its bytes arrived.
  assert.equal(v.files[0].isImage, false)
  assert.equal(v.files[1].downloadStatus, 'too_large')
  const loaded = mapThreadView(d, { f1: 'blob:x' })
  assert.equal(loaded.files[0].isImage, true)
  assert.equal(loaded.files[0].filePath, 'blob:x')
  assert.equal(mapThreadView(d, { f1: 'failed' }).files[0].isImage, false)
  assert.deepEqual(fetchableImages(d), ['f1'])

  const p = mapProgress({ id: 't1', status: 'translating', phase: 'translate', done: 2, total: 5, error_code: null })
  assert.deepEqual(p, { id: 't1', status: 'translating', phase: 'translate', done: 2, total: 5, errorCode: null, error: null })
  assert.equal(mapProgress({ id: 't', status: 'x', phase: 'y', done: 0, total: null, error_code: null }).phase, 'queued')
})

test('search: remembered, sent, and a stale answer dropped', () => {
  const { store, sent } = harness()
  store.load('bug')
  assert.equal(sent[0].cmd.query, 'bug')
  store.load()
  assert.equal(sent[1].cmd.query, 'bug', 'a reload keeps the search')
  store.apply({ kind: 'slack_thread_list', threads: [row()], query: 'other' })
  assert.equal(store.state.threads, null, 'answer for an older search')
  store.apply({ kind: 'slack_thread_list', threads: [row()], query: 'bug' })
  assert.equal(store.state.threads.length, 1)
  // An older Host echoes no query: always taken.
  store.apply({ kind: 'slack_thread_list', threads: [], query: null })
  assert.equal(store.state.threads.length, 0)
})

test('list loading clears on the ack (Reload spinner)', () => {
  const { store, ack } = harness()
  store.load()
  assert.equal(store.state.listLoading, true)
  ack(0, true)
  assert.equal(store.state.listLoading, false)
})

test('live progress updates the row and the open thread; a removal closes it', () => {
  const { store } = harness()
  store.apply({ kind: 'slack_thread_list', threads: [row({ fetch_status: 'pending' })], query: null })
  store.get('t1')
  store.apply({ kind: 'slack_thread_detail', thread: toSlackThreadDetail({ ...row({ fetch_status: 'pending' }), messages: [] }) })
  store.apply({
    kind: 'slack_thread_progress',
    progress: { id: 't1', status: 'fetching', phase: 'messages', done: 1, total: 4, error_code: null },
  })
  assert.equal(store.state.threads[0].fetch_status, 'fetching')
  assert.equal(store.state.detail.fetch_status, 'fetching')
  assert.equal(store.state.progress.t1.done, 1)
  store.apply({ kind: 'slack_thread_removed', id: 't1' })
  assert.equal(store.state.threads.length, 0)
  assert.equal(store.state.detailId, null)
  assert.equal(store.state.progress.t1, undefined)
})

test('a failed re-read keeps the thread and says why; a good one clears it', () => {
  const { store, ack } = harness()
  store.get('t1')
  store.apply({ kind: 'slack_thread_detail', thread: toSlackThreadDetail({ ...row(), messages: [] }) })
  store.get('t1')
  ack(1, false, 'rate_limited')
  assert.ok(store.state.detail, 'the last good copy stays')
  assert.equal(store.state.detailFailed, false)
  assert.equal(store.state.detailErrorCode, 'rate_limited')
  assert.equal(store.state.detailError, 'sentence:rate_limited')
  store.apply({ kind: 'slack_thread_detail', thread: toSlackThreadDetail({ ...row(), messages: [] }) })
  assert.equal(store.state.detailError, null)
})

test('reply and rename answer with the refusal code', async () => {
  const { store, sent, ack } = harness()
  const r = store.postReply('t1', 'hi', 'm1')
  assert.equal(sent[0].cmd.client_msg_id, 'm1')
  ack(0, false, 'not_in_channel')
  assert.deepEqual(await r, { ok: false, reason: 'not_in_channel' })
  const n = store.renameThread('t1', 'x')
  ack(1, false, 'invalid_title')
  assert.deepEqual(await n, { ok: false, reason: 'invalid_title' })
})

test('delete drops the row and closes the open thread', async () => {
  const { store, sent, ack } = harness()
  store.apply({ kind: 'slack_thread_list', threads: [row(), row({ id: 't2' })], query: null })
  store.get('t1')
  const r = store.remove('t1')
  assert.equal(sent[1].cmd.action, 'slack_thread_delete')
  ack(1, true)
  assert.deepEqual(await r, { ok: true, reason: null })
  assert.deepEqual(store.state.threads.map((t) => t.id), ['t2'])
  assert.equal(store.state.detailId, null)
})

test('reply translation resolves from its frame, rejects with the code', async () => {
  const { store, ack } = harness()
  const ok = store.translateReply('xin chào', 'm1')
  ack(0, true)
  store.apply({ kind: 'slack_reply_translation', client_msg_id: 'm1', text: 'Hello', error_code: null })
  assert.equal(await ok, 'Hello')
  const bad = store.translateReply('x', 'm2')
  store.apply({ kind: 'slack_reply_translation', client_msg_id: 'm2', text: null, error_code: 'reply_translate_failed' })
  await assert.rejects(bad, /^Error: reply_translate_failed: /)
  const refused = store.translateReply('x', 'm3')
  ack(2, false, 'busy')
  await assert.rejects(refused, /busy: /)
})

test('customers and token status', async () => {
  const { store, ack } = harness()
  store.apply({ kind: 'slack_customers', customers: [{ team_id: 'T1', user_id: 'U1' }] })
  assert.equal(store.isCustomer('T1', 'U1'), true)
  assert.equal(store.isCustomer('T1', 'U2'), false)
  const s = store.tokens()
  store.apply(parseStreamPayload({ kind: 'slack_token_status', state: 'none' }))
  assert.deepEqual(await s, { slack: 'none', discord: null })
  const refused = store.tokens()
  ack(1, false, 'not_allowed')
  assert.deepEqual(await refused, { slack: null, discord: null })
})

test('images: fetched a few at a time, once each; a refusal is remembered', () => {
  const { store, sent, ack } = harness()
  store.fetchFiles(['f1', 'f2', 'f3'])
  assert.equal(sent.length, 2, 'two at a time')
  store.fetchFiles(['f1'])
  assert.equal(sent.length, 2, 'never twice')
  store.apply({ kind: 'slack_file_data', file_id: 'f1', mime: 'image/png', data: 'iVBORw0KGgo=' })
  assert.ok(store.state.files.f1.startsWith('blob:'))
  assert.equal(sent.length, 3, 'the next one goes out')
  ack(1, false, 'too_large')
  assert.equal(store.state.files.f2, 'failed')
  store.reset()
  assert.deepEqual(store.state.files, {})
})

test('helpers: local search, refusal wording, image sources', () => {
  const r = { title: 'Login error', channel: 'general', workspace: 'Acme', preview: 'x', last_text: 'Deploy done' }
  assert.equal(matchesSlackQuery(r, ''), true)
  assert.equal(matchesSlackQuery(r, ' LOGIN '), true)
  assert.equal(matchesSlackQuery(r, 'deploy'), true)
  assert.equal(matchesSlackQuery(r, 'acme'), true)
  assert.equal(matchesSlackQuery(r, 'nope'), false)
  const knows = (c) => c === 'not_in_channel'
  assert.equal(slackRefusal('not_in_channel', knows, 'S'), 'not_in_channel: ')
  assert.equal(slackRefusal('rate_limited', knows, 'S'), 'S')
  assert.equal(slackRefusal(null, knows, 'S'), 'S')
  assert.equal(webImageSrc('blob:https://x/1'), 'blob:https://x/1')
  assert.equal(webImageSrc('https://avatars.example.test/a.png'), 'https://avatars.example.test/a.png')
  assert.equal(webImageSrc('/Users/x/Library/a.png'), null)
  assert.equal(webImageSrc('http://x/a.png'), null)
  assert.equal(webImageSrc('javascript:alert(1)'), null)
})
