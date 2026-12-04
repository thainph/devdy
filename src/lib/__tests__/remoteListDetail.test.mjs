// Unit tests for the web list/detail panes' pure parts: note / todo saves
// (controller/desktop/sources/items.ts), the Slack error split shared by the
// desktop and web reply composer (lib/slackTypes.ts) and the Slack store's
// reconnect reload (controller/slackStore.ts).
// Run: node --test src/lib/__tests__/remoteListDetail.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { loadedNote, noteSave, todoSave } from '../../controller/desktop/sources/items.ts'
import { errorCode } from '../slackTypes.ts'
import { createSlackStore } from '../../controller/slackStore.ts'

const note = {
  id: 'n1', title: 'Arch', content: 'Full text\n\nmore', project_id: 'p1', updated_at: '2026-12-01T00:00:00Z',
}
const todo = {
  id: 't1', text: 'Do it', done: false, project_id: null, due_date: '2026-12-10', created_at: '2026-12-01T00:00:00Z',
}

test('loadedNote: only the full note of the selected id counts', () => {
  assert.equal(loadedNote('n1', note), note)
  assert.equal(loadedNote('n2', note), null, 'another note is still loading')
  assert.equal(loadedNote('n1', null), null, 'nothing loaded yet')
  assert.equal(loadedNote(null, note), null)
})

test('noteSave: a title change keeps the loaded text and project, and diffs against it', () => {
  const s = noteSave(note, { title: 'Renamed' })
  assert.deepEqual(s, { id: 'n1', title: 'Renamed', content: 'Full text\n\nmore', projectId: 'p1', base: note })
})

test('noteSave: clearing the project sends an empty id', () => {
  assert.equal(noteSave(note, { projectId: null }).projectId, '')
  assert.equal(noteSave(note, { content: 'x' }).projectId, 'p1')
})

test('todoSave: due date and project changes leave the text alone', () => {
  assert.deepEqual(todoSave(todo, { dueDate: null }), {
    id: 't1', text: 'Do it', dueDate: '', projectId: '', base: todo,
  })
  assert.deepEqual(todoSave(todo, { projectId: 'p2' }), {
    id: 't1', text: 'Do it', dueDate: '2026-12-10', projectId: 'p2', base: todo,
  })
})

test('errorCode: splits "code: detail", plain messages have no code', () => {
  assert.deepEqual(errorCode(new Error('no_token: Slack token missing')), { code: 'no_token', detail: 'Slack token missing' })
  assert.deepEqual(errorCode('rate_limited: retry'), { code: 'rate_limited', detail: 'retry' })
  assert.deepEqual(errorCode(new Error('No Slack token is set up.')), { code: null, detail: 'No Slack token is set up.' })
})

function slackHarness() {
  const sent = []
  const store = createSlackStore((cmd) => {
    sent.push(cmd)
    return true
  }, (reason) => `error:${reason}`)
  return { store, sent }
}

test('reload after a reconnect re-reads the list and the open thread', () => {
  const { store, sent } = slackHarness()
  store.apply({ kind: 'slack_thread_list', threads: [] })
  store.get('a')
  sent.length = 0
  store.reload()
  assert.deepEqual(sent.map((c) => c.action), ['slack_threads_list', 'slack_thread_get'])
  assert.equal(sent[1].item_id, 'a')
})

test('reload with no thread open re-reads only the list; an unopened tab nothing', () => {
  const { store, sent } = slackHarness()
  store.reload()
  assert.deepEqual(sent, [])
  store.apply({ kind: 'slack_thread_list', threads: [] })
  store.reload()
  assert.deepEqual(sent.map((c) => c.action), ['slack_threads_list'])
})
