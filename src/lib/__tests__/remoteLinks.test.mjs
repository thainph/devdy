// Unit tests for the web layout's linked sessions (host feature
// `linked_sessions`): the `linked_runs` frame parser and commands
// (controller/protocol.ts), the wire → SessionLink mapper
// (lib/remoteDesktop/linkedRuns.ts), the links source
// (controller/desktop/sources/links.ts), the composer reference
// (lib/linkReference.ts) and the adds that dedupe on client_msg_id
// (controller/dataStore.ts, controller/slackStore.ts).
// Run: node --test src/lib/__tests__/remoteLinks.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  hostHas,
  itemStartSessionCmd,
  linkedRunUnlinkCmd,
  linkedRunsListCmd,
  noteAddCmd,
  parseStreamPayload,
  slackThreadDraftSessionCmd,
  todoAddCmd,
} from '../../controller/protocol.ts'
import { linkKey, runDraftKey, toSessionLink, toSessionLinks } from '../remoteDesktop/linkedRuns.ts'
import { createLinksSource } from '../../controller/desktop/sources/links.ts'
import { linkReference } from '../linkReference.ts'
import { createRetryMsgId } from '../remoteDesktop/retryMsgId.ts'
import { createDataStore } from '../../controller/dataStore.ts'
import { createSlackStore } from '../../controller/slackStore.ts'

const wireRun = {
  run_id: 'r1',
  project_id: 'p1',
  source: 'created_from_item',
  linked_at: '2026-12-01T00:00:00Z',
  title: 'Fix login',
  run_type: 'session',
  ref_number: null,
  status: 'running',
  engine: 'claude',
  last_activity_at: '2026-12-02T00:00:00Z',
}

/** A fake `send` that records commands and lets the test answer their acks. */
function fakeSend() {
  const sent = []
  const send = (cmd, onAck) => {
    sent.push({ cmd, onAck })
    return true
  }
  return { sent, send, last: () => sent[sent.length - 1] }
}

test('linked_runs frames parse; malformed rows and kinds are dropped', () => {
  const p = parseStreamPayload({
    kind: 'linked_runs',
    link_kind: 'note',
    item_id: 'n1',
    runs: [wireRun, { run_id: 'r2', project_id: 'p1' }, { project_id: 'p1' }, null],
  })
  assert.equal(p.kind, 'linked_runs')
  assert.equal(p.link_kind, 'note')
  assert.equal(p.item_id, 'n1')
  assert.equal(p.runs.length, 2)
  assert.deepEqual(p.runs[0], wireRun)
  // Missing optional fields get their defaults.
  assert.equal(p.runs[1].title, null)
  assert.equal(p.runs[1].source, 'manual')
  assert.equal(p.runs[1].status, 'fetched')
  assert.equal(parseStreamPayload({ kind: 'linked_runs', link_kind: 'run', item_id: 'x', runs: [] }), null)
  assert.equal(parseStreamPayload({ kind: 'linked_runs', link_kind: 'todo', runs: [] }), null)
})

test('linked-session commands carry the target kind and id', () => {
  assert.deepEqual(linkedRunsListCmd('slack', 't1'), {
    kind: 'cmd', action: 'linked_runs_list', link_kind: 'slack', item_id: 't1',
  })
  assert.deepEqual(linkedRunUnlinkCmd('todo', 'x1', 'r1'), {
    kind: 'cmd', action: 'linked_run_unlink', link_kind: 'todo', item_id: 'x1', run_id: 'r1',
  })
  assert.deepEqual(itemStartSessionCmd('note', 'n1', 'p1', 'm1'), {
    kind: 'cmd', action: 'item_start_session', link_kind: 'note', item_id: 'n1', project_id: 'p1', client_msg_id: 'm1',
  })
  assert.deepEqual(slackThreadDraftSessionCmd('t1', 'p1', 'm2'), {
    kind: 'cmd', action: 'slack_thread_start_session', item_id: 't1', project_id: 'p1', draft: true, client_msg_id: 'm2',
  })
  // The adds only carry a client id when given one (an older Host ignores it).
  assert.equal(todoAddCmd({ text: 'x', clientMsgId: 'c1' }).client_msg_id, 'c1')
  assert.equal(todoAddCmd({ text: 'x' }).client_msg_id, undefined)
  assert.equal(noteAddCmd({ title: 't', content: '', clientMsgId: 'c2' }).client_msg_id, 'c2')
  assert.equal(noteAddCmd({ title: 't', content: '' }).client_msg_id, undefined)
})

test('the host feature gates the linked sessions', () => {
  assert.equal(hostHas(['data', 'linked_sessions'], 'linked_sessions'), true)
  assert.equal(hostHas(['data', 'slack_actions'], 'linked_sessions'), false)
  assert.equal(hostHas(null, 'linked_sessions'), false)
})

test('toSessionLink maps the wire row onto the desktop SessionLink', () => {
  assert.deepEqual(toSessionLink(wireRun), {
    runId: 'r1',
    projectId: 'p1',
    source: 'created_from_item',
    linkedAt: '2026-12-01T00:00:00Z',
    title: 'Fix login',
    runType: 'session',
    refNumber: null,
    status: 'running',
    engine: 'claude',
    lastActivityAt: '2026-12-02T00:00:00Z',
  })
  // Unknown source / raw error status are normalised.
  const odd = toSessionLink({ ...wireRun, source: 'mystery', status: 'error' })
  assert.equal(odd.source, 'manual')
  assert.equal(odd.status, 'failed')
  assert.equal(toSessionLink({ ...wireRun, status: 'weird' }).status, 'fetched')
  assert.deepEqual(toSessionLinks([wireRun, { ...wireRun, run_id: 'r2' }]).map((l) => l.runId), ['r1', 'r2'])
  assert.equal(linkKey('todo', 'x'), 'todo:x')
  assert.equal(runDraftKey('r9'), 'remote:r9')
})

test('linkReference: the composer text the desktop prefills', () => {
  assert.equal(linkReference('slack', 't1', 'Login error'), '[Slack] Login error (id: t1)')
  assert.equal(linkReference('note', 'n1', 'Arch'), '[Note] Arch (id: n1)')
  assert.equal(linkReference('todo', 'x1'), '[Todo] (id: x1)')
})

test('links source: load, apply, and optimistic unlink restored on refusal', async () => {
  const f = fakeSend()
  const links = createLinksSource(f.send)
  assert.deepEqual(links.linksOf('note', 'n1'), [])
  links.load('note', 'n1')
  assert.deepEqual(f.last().cmd, linkedRunsListCmd('note', 'n1'))
  links.apply({ kind: 'linked_runs', link_kind: 'note', item_id: 'n1', runs: [wireRun, { ...wireRun, run_id: 'r2' }] })
  assert.deepEqual(links.linksOf('note', 'n1').map((l) => l.runId), ['r1', 'r2'])
  // Another kind with the same id is another target.
  assert.deepEqual(links.linksOf('todo', 'n1'), [])

  const refused = links.unlink('note', 'n1', 'r1')
  assert.deepEqual(links.linksOf('note', 'n1').map((l) => l.runId), ['r2'])
  f.last().onAck(false, 'rate_limited')
  assert.equal(await refused, 'rate_limited')
  assert.deepEqual(links.linksOf('note', 'n1').map((l) => l.runId), ['r1', 'r2'])

  const ok = links.unlink('note', 'n1', 'r1')
  f.last().onAck(true, null)
  assert.equal(await ok, null)
  assert.deepEqual(links.linksOf('note', 'n1').map((l) => l.runId), ['r2'])

  links.reset()
  assert.deepEqual(links.linksOf('note', 'n1'), [])
})

test('links source: a new session is one at a time per target and re-reads the list', async () => {
  const f = fakeSend()
  const links = createLinksSource(f.send)
  const first = links.startSession('slack', 't1', 'p1')
  const start = f.last().cmd
  assert.equal(start.action, 'slack_thread_start_session')
  assert.equal(start.draft, true)
  assert.ok(start.client_msg_id, 'a client id so a re-send makes one session')
  // A second click while the first is in flight does nothing.
  assert.equal(await links.startSession('slack', 't1', 'p1'), null)
  assert.equal(f.sent.length, 1)
  f.last().onAck(true, null, 'run-9')
  assert.deepEqual(await first, { ok: true, runId: 'run-9' })
  assert.deepEqual(f.last().cmd, linkedRunsListCmd('slack', 't1'))

  const todo = links.startSession('todo', 'x1', 'p1')
  assert.equal(f.last().cmd.action, 'item_start_session')
  assert.equal(f.last().cmd.link_kind, 'todo')
  f.last().onAck(false, 'need_project')
  assert.deepEqual(await todo, { ok: false, reason: 'need_project' })
  // After the refusal the target can be tried again.
  void links.startSession('todo', 'x1', 'p1')
  assert.equal(f.last().cmd.action, 'item_start_session')
})

test('links source: not connected answers at once', async () => {
  const links = createLinksSource(() => false)
  assert.deepEqual(await links.startSession('note', 'n1', 'p1'), { ok: false, reason: 'not_connected' })
  assert.equal(await links.unlink('note', 'n1', 'r1'), 'not_connected')
})

test('dataStore.addTodo / addNote send the client id and name the created item', async () => {
  const f = fakeSend()
  const data = createDataStore(f.send, (r) => `E:${r}`)
  const todo = data.addTodo({ text: 'Ship', projectId: 'p1', dueDate: '2026-12-10', priority: 1, clientMsgId: 'm1' })
  assert.equal(f.last().cmd.action, 'todo_add')
  assert.equal(f.last().cmd.client_msg_id, 'm1')
  assert.equal(f.last().cmd.priority, 1)
  f.last().onAck(true, 'duplicate_request', null, 't-1')
  assert.deepEqual(await todo, { ok: true, code: null, runId: null, itemId: 't-1' })

  const note = data.addNote({ title: 'Arch', content: 'x', clientMsgId: 'm2' })
  const add = f.last()
  assert.equal(add.cmd.action, 'note_add')
  assert.equal(add.cmd.client_msg_id, 'm2')
  add.onAck(true, null, null, 'n-1')
  assert.equal((await note).itemId, 'n-1')
  // Accepted: the list is re-read.
  assert.equal(f.last().cmd.action, 'note_list')

  const refused = data.addNote({ title: 'x', content: '' })
  f.last().onAck(false, 'rate_limited')
  assert.equal((await refused).ok, false)
  assert.equal(data.state.error, 'E:rate_limited')
})

test('slackStore.addThread answers with the id or the refusal code', async () => {
  const f = fakeSend()
  const slack = createSlackStore(f.send, (r) => `E:${r}`)
  const ok = slack.addThread('https://acme.slack.com/archives/C1/p1', 'p1', 'm1')
  assert.equal(f.last().cmd.client_msg_id, 'm1')
  f.last().onAck(true, null, null, 't-1')
  assert.deepEqual(await ok, { id: 't-1', reason: null })
  const refused = slack.addThread('https://x', null)
  f.last().onAck(false, 'invalid_link')
  assert.deepEqual(await refused, { id: null, reason: 'invalid_link' })
  // The phone's add keeps its shape.
  const plain = slack.add('https://y', null)
  f.last().onAck(true, null, null, 't-2')
  assert.equal(await plain, 't-2')
})

test('createRetryMsgId: same id for an unchanged retry, a new one once the draft changes or saved', () => {
  let n = 0
  const ids = createRetryMsgId(() => `id-${++n}`)
  const draft = { kind: 'todo', text: 'Ship', projectId: 'p1' }
  const first = ids.idFor(draft)
  // A failed save retried as is: the same id (the Host may have applied it).
  assert.equal(ids.idFor({ ...draft }), first)
  // The draft was edited after the failure: a new id.
  const edited = ids.idFor({ ...draft, text: 'Ship it' })
  assert.notEqual(edited, first)
  assert.equal(ids.idFor({ ...draft, text: 'Ship it' }), edited)
  // Saved: the next item gets a new id even with the same content.
  ids.done()
  assert.notEqual(ids.idFor({ ...draft, text: 'Ship it' }), edited)
})

test('links source: refreshShown re-reads the last target loaded per kind', () => {
  const f = fakeSend()
  const links = createLinksSource(f.send)
  links.refreshShown()
  assert.equal(f.sent.length, 0)
  links.load('note', 'n1')
  links.load('note', 'n2')
  links.load('slack', 't1')
  f.sent.length = 0
  links.refreshShown()
  assert.deepEqual(
    f.sent.map((x) => x.cmd),
    [linkedRunsListCmd('note', 'n2'), linkedRunsListCmd('slack', 't1')],
  )
  links.reset()
  f.sent.length = 0
  links.refreshShown()
  assert.equal(f.sent.length, 0)
})
