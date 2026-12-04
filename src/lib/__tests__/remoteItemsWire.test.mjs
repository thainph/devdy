// Wire of the web Notes / Todos extras (host features items_v2, focus_ai).
// Run: node --test src/lib/__tests__/remoteItemsWire.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  focusAiCancelCmd,
  focusAiSuggestCmd,
  noteAddCmd,
  parseStreamPayload,
  readItemFileCmd,
  todoAddCmd,
  todoStartAiCmd,
} from '../../controller/protocol.ts'
import { createDataStore } from '../../controller/dataStore.ts'

test('adds carry the capture run only with a project', () => {
  assert.equal(todoAddCmd({ text: 'x', projectId: 'p1', runId: 'r1' }).run_id, 'r1')
  assert.equal(todoAddCmd({ text: 'x', runId: 'r1' }).run_id, undefined)
  assert.equal(noteAddCmd({ title: 't', content: '', projectId: 'p1', runId: 'r1' }).run_id, 'r1')
  assert.equal(noteAddCmd({ title: 't', content: '', projectId: 'p1' }).run_id, undefined)
})

test('a project-scoped file read names no run', () => {
  assert.deepEqual(readItemFileCmd('p1', 'docs/a.md', 'q1'), {
    kind: 'cmd',
    action: 'read_project_file',
    project_id: 'p1',
    path: 'docs/a.md',
    request_id: 'q1',
  })
})

test('AI commands', () => {
  assert.deepEqual(todoStartAiCmd('t1', 'm1'), { kind: 'cmd', action: 'todo_start_ai', item_id: 't1', client_msg_id: 'm1' })
  assert.deepEqual(focusAiSuggestCmd({ requestId: 'r', sourceUrl: ' https://x/1 ', projectId: null, title: '  ' }), {
    kind: 'cmd',
    action: 'focus_ai_suggest',
    request_id: 'r',
    source_url: 'https://x/1',
  })
  assert.equal(focusAiSuggestCmd({ requestId: 'r', sourceUrl: 'u', projectId: 'p', title: 'T' }).project_id, 'p')
  assert.deepEqual(focusAiCancelCmd('r'), { kind: 'cmd', action: 'focus_ai_cancel', request_id: 'r' })
})

test('focus_ai_result parses a suggestion or a code', () => {
  const ok = parseStreamPayload({
    kind: 'focus_ai_result',
    request_id: 'r',
    ai_kind: 'suggest',
    ok: true,
    result: { title: 'T', due_date: '2026-06-02', priority: 7, estimate_min: 30, reason: 'why' },
  })
  assert.equal(ok.ok, true)
  assert.equal(ok.result.title, 'T')
  assert.equal(ok.result.priority, 2, 'an unknown priority is normal')
  assert.equal(ok.result.due_time, null)
  const bad = parseStreamPayload({ kind: 'focus_ai_result', request_id: 'r', ai_kind: 'suggest', ok: false, error: 'busy' })
  assert.equal(bad.ok, false)
  assert.equal(bad.error, 'busy')
  const broken = parseStreamPayload({ kind: 'focus_ai_result', request_id: 'r', ok: true, result: {} })
  assert.equal(broken.ok, false, 'a result without a title is not used')
  assert.equal(parseStreamPayload({ kind: 'focus_ai_result', ok: true }), null)
})

test('todo and note rows keep the new fields; file replies their project', () => {
  const todos = parseStreamPayload({
    kind: 'todo_list',
    todos: [{ id: 't', text: 'x', done: false, created_at: 'c', status: 'waiting', linked_run_count: 2, effective_due: 'e' }],
  })
  assert.equal(todos.todos[0].status, 'waiting')
  assert.equal(todos.todos[0].linked_run_count, 2)
  const file = parseStreamPayload({
    kind: 'project_file', run_id: '', project_id: 'p1', request_id: 'q', path: 'a', file_kind: 'text', content: 'x',
  })
  assert.equal(file.project_id, 'p1')
})

function fakeSend() {
  const sent = []
  return { sent, send: (cmd, onAck) => (sent.push({ cmd, onAck }), true) }
}

test('the full-body note search keeps the list and records its hits', () => {
  const { sent, send } = fakeSend()
  const data = createDataStore(send, (r) => `err:${r}`)
  const row = (id) => ({ id, title: id, preview: '', updated_at: 'u' })
  data.apply({ kind: 'note_list', notes: [row('a'), row('b')], project_id: null, query: null })
  data.searchNotes('  zebra ')
  assert.equal(sent.at(-1).cmd.action, 'note_search')
  assert.equal(sent.at(-1).cmd.query, 'zebra')
  assert.equal(data.state.noteSearch.ids, null)
  data.apply({ kind: 'note_list', notes: [row('b')], project_id: null, query: 'zebra' })
  assert.deepEqual(data.state.noteSearch.ids, ['b'])
  assert.equal(data.state.notes.length, 2, 'the list stays')
  // A late answer to an older search is dropped.
  data.searchNotes('zeb')
  data.apply({ kind: 'note_list', notes: [row('b')], project_id: null, query: 'zebra' })
  assert.equal(data.state.noteSearch.ids, null)
  data.searchNotes('')
  assert.equal(sent.at(-1).cmd.query, 'zeb', 'a blank search sends nothing')
})

test('deleteMany stops at the first refusal; notes re-list once', async () => {
  const { sent, send } = fakeSend()
  const data = createDataStore(send, (r) => `err:${r}`)
  const going = data.deleteMany('note', ['a', 'b', 'c'])
  await Promise.resolve()
  sent.at(-1).onAck(true)
  await new Promise((r) => setTimeout(r))
  sent.at(-1).onAck(false, 'not_found')
  assert.equal(await going, 1)
  assert.deepEqual(sent.map((s) => s.cmd.action), ['note_delete', 'note_delete', 'note_list'])
})

test('a busy todo move reports its code', async () => {
  const { sent, send } = fakeSend()
  const data = createDataStore(send, (r) => `err:${r}`)
  const base = { id: 't1', text: 'x', done: false, project_id: 'p1', created_at: 'c' }
  const moving = data.saveTodoAck({ id: 't1', text: 'x', dueDate: '', projectId: 'p2', base })
  sent.at(-1).onAck(false, 'run_active')
  const out = await moving
  assert.equal(out.ok, false)
  assert.equal(out.code, 'run_active')
})
