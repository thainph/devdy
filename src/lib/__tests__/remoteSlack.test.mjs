// Unit tests for the Controller's Slack Threads store (controller/slackStore.ts).
// Run: node --test src/lib/__tests__/remoteSlack.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { createSlackStore } from '../../controller/slackStore.ts'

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
