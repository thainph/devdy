// Unit tests for the Controller's Slack Threads store (controller/slackStore.ts).
// Run: node --test src/lib/__tests__/remoteSlack.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { createSlackStore } from '../../controller/slackStore.ts'
import { parseStreamPayload } from '../../controller/protocol.ts'

/** A store over a fake room: `sent` records commands, `acks` their ack handlers. */
function harness() {
  const sent = []
  const acks = []
  const store = createSlackStore((cmd, onAck) => {
    sent.push(cmd)
    acks.push(onAck)
    return true
  }, (reason) => `error:${reason}`)
  return { store, sent, acks }
}

function thread(id, texts = ['hi']) {
  return {
    id, title: `T ${id}`, workspace: null, channel: null, preview: '', fetch_status: 'ok',
    new_count: 0, reply_count: 0, updated_at: '2026-12-01T00:00:00Z', project_id: null, fetched_at: null,
    messages: texts.map((text, i) => ({ ts: String(i), author_name: 'a', text, posted_at: '2026-12-01T00:00:00Z', is_bot: false })),
  }
}

test('reloadIfOpen re-reads the open thread and keeps its messages meanwhile', () => {
  const { store, sent } = harness()
  store.get('a')
  store.apply({ kind: 'slack_thread_detail', thread: thread('a') })
  store.reloadIfOpen('a')
  assert.equal(sent.at(-1).action, 'slack_thread_get')
  assert.equal(store.state.detail?.id, 'a')
  store.apply({ kind: 'slack_thread_detail', thread: thread('a', ['hi', 'reply']) })
  assert.equal(store.state.detail?.messages.length, 2)
})

test('a reply that lands after Back does not reopen the thread', () => {
  const { store, sent } = harness()
  store.get('a')
  store.apply({ kind: 'slack_thread_detail', thread: thread('a') })
  store.back()
  const before = sent.length
  store.reloadIfOpen('a')
  assert.equal(sent.length, before)
  assert.equal(store.state.detailId, null)
})

test('a reply that lands after opening another thread leaves that thread open', () => {
  const { store, sent } = harness()
  store.get('a')
  store.back()
  store.get('b')
  const before = sent.length
  store.reloadIfOpen('a')
  assert.equal(sent.length, before)
  assert.equal(store.state.detailId, 'b')
})

test('a late detail for a thread the user left is dropped', () => {
  const { store } = harness()
  store.get('a')
  store.back()
  store.apply({ kind: 'slack_thread_detail', thread: thread('a') })
  assert.equal(store.state.detail, null)
  store.get('b')
  store.apply({ kind: 'slack_thread_detail', thread: thread('a') })
  assert.equal(store.state.detail, null)
})

test('refresh is busy until acked, then re-reads the open thread', () => {
  const { store, sent, acks } = harness()
  store.get('a')
  store.apply({ kind: 'slack_thread_detail', thread: thread('a') })
  store.refresh('a')
  assert.equal(store.state.detailRefreshing, true)
  store.refresh('a')
  assert.equal(sent.filter((c) => c.action === 'slack_thread_refresh').length, 1)
  acks.at(-1)(true)
  assert.equal(store.state.detailRefreshing, false)
  assert.equal(sent.at(-1).action, 'slack_thread_get')
  assert.equal(store.state.detail?.id, 'a')
})

test('a refused refresh reports the error and does not re-read', () => {
  const { store, sent, acks } = harness()
  store.get('a')
  store.refresh('a')
  const before = sent.length
  acks.at(-1)(false, 'rate_limited')
  assert.equal(store.state.detailRefreshing, false)
  assert.equal(store.state.error, 'error:rate_limited')
  assert.equal(sent.length, before)
})

test('opening a thread clears its list badge but keeps the count for the divider', () => {
  const { store } = harness()
  store.apply({ kind: 'slack_thread_list', threads: [{ ...thread('a'), new_count: 3 }] })
  store.get('a')
  store.apply({ kind: 'slack_thread_detail', thread: { ...thread('a'), new_count: 3 } })
  assert.equal(store.state.threads[0].new_count, 0)
  assert.equal(store.state.detail.new_count, 3)
})

test('startSession sends project + prompt once and resolves with the run', async () => {
  const { store, sent, acks } = harness()
  const p = store.startSession('a', 'p1', 'Investigate', 'm1')
  const again = await store.startSession('a', 'p1', 'Investigate', 'm1')
  assert.equal(again, null, 'a second tap while busy is not sent')
  const cmd = sent.at(-1)
  assert.equal(cmd.action, 'slack_thread_start_session')
  assert.equal(cmd.item_id, 'a')
  assert.equal(cmd.project_id, 'p1')
  assert.equal(cmd.text, 'Investigate')
  assert.equal(cmd.client_msg_id, 'm1')
  assert.equal(sent.filter((c) => c.action === 'slack_thread_start_session').length, 1)
  acks.at(-1)(true, null, 'run-1')
  assert.equal(await p, 'run-1')
})

test('add resolves with the thread id; a refusal reports the error', async () => {
  const { store, sent, acks } = harness()
  const ok = store.add('https://acme.slack.com/archives/C1/p1700000000000100', null, 'k')
  assert.equal(sent.at(-1).action, 'slack_thread_add')
  assert.equal(sent.at(-1).project_id, undefined)
  acks.at(-1)(true, null, null, 't9')
  assert.equal(await ok, 't9')
  const bad = store.add('nope', 'p1')
  acks.at(-1)(false, 'invalid_link')
  assert.equal(await bad, null)
  assert.equal(store.state.error, 'error:invalid_link')
})

test('rename / project / retranslate re-read the open thread once accepted', async () => {
  const { store, sent, acks } = harness()
  store.get('a')
  for (const [run, action] of [
    [() => store.rename('a', 'New name'), 'slack_thread_rename'],
    [() => store.setProject('a', null), 'slack_thread_set_project'],
    [() => store.retranslate('a'), 'slack_thread_retranslate'],
  ]) {
    const p = run()
    assert.equal(sent.at(-1).action, action)
    acks.at(-1)(true)
    assert.equal(await p, true)
    assert.equal(sent.at(-1).action, 'slack_thread_get')
  }
  assert.equal(sent.find((c) => c.action === 'slack_thread_rename').title, 'New name')
  assert.equal('project_id' in sent.find((c) => c.action === 'slack_thread_set_project'), false)
})

test('an older Host detail parses with P23 defaults', () => {
  const p = parseStreamPayload({
    kind: 'slack_thread_detail',
    thread: {
      id: 't', title: 'T', preview: '', fetch_status: 'ready', new_count: 1, reply_count: 1, updated_at: 'x',
      messages: [{ ts: '1', author_name: 'A', text: 'hi', posted_at: 'x', is_bot: false }],
    },
  })
  const t = p.thread
  assert.deepEqual(t.users, {})
  assert.deepEqual(t.participants, [])
  assert.equal(t.last_by_me, null)
  assert.deepEqual(t.messages[0].files, [])
  assert.equal(t.messages[0].text_original, null)
  assert.equal(t.self_user_id, null)
})
