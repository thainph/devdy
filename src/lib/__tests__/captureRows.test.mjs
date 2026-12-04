// Unit tests for lib/remoteDesktop/captureRows.ts (the web picker / linked menus).
// Run: node --test src/lib/__tests__/captureRows.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { toCaptureNote, toCaptureTodo, toDesktopThread, toRunLinkedItem } from '../remoteDesktop/captureRows.ts'

test('a wire thread reads like a desktop thread', () => {
  const th = toDesktopThread({
    id: 't1',
    title: 'Deploy question',
    workspace: 'acme',
    channel: 'ops',
    preview: 'Can we ship?',
    fetch_status: 'translating',
    new_count: 2,
    reply_count: 5,
    updated_at: '2026-06-01T09:00:00Z',
    project_id: 'p1',
    fetched_at: null,
  })
  assert.equal(th.channel, 'ops')
  assert.equal(th.projectId, 'p1')
  assert.equal(th.fetchStatus, 'translating')
  assert.deepEqual(th.warnings, [])
  assert.equal(th.updatedAt, '2026-06-01T09:00:00Z')
  // An unknown status reads as ready (no spinner forever).
  assert.equal(toDesktopThread({ ...th, fetch_status: 'weird', project_id: null, updated_at: '', fetched_at: null, new_count: 0, reply_count: 0, workspace: null, channel: null, preview: '' }).fetchStatus, 'ready')
})

test('notes, todos and linked items keep what the menus read', () => {
  assert.deepEqual(toCaptureNote({ id: 'n1', title: '', preview: 'Body', updated_at: 'u' }), {
    id: 'n1',
    title: '',
    content: 'Body',
    project_id: null,
    updated_at: 'u',
  })
  assert.equal(toCaptureTodo({ id: 'x', text: 'Do it', done: true, created_at: 'c' }).done, true)
  const it = toRunLinkedItem({ kind: 'todo', id: 'x', title: '', text: 'Do it', done: false, project_id: 'p', linked_at: 'l' })
  assert.equal(it.projectId, 'p')
  assert.equal(it.linkedAt, 'l')
})
