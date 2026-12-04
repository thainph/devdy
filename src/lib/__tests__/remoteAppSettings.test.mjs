// Unit tests for lib/remoteDesktop/appSettings.ts (web Settings bookkeeping).
// Run: node --test src/lib/__tests__/remoteAppSettings.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { changedSettings, mergePromptRows, promptWrite } from '../remoteDesktop/appSettings.ts'

test('only the changed keys are written back', () => {
  assert.deepEqual(changedSettings({ a: '1', b: 'x' }, { a: '1', b: 'y', c: '' }), { b: 'y' })
  assert.deepEqual(changedSettings({ a: '1' }, { a: '1' }), {})
})

test('a prompt row is added once it has content, then updated', () => {
  const saved = [{ id: 'p1', title: 'T', body: 'B' }]
  assert.equal(promptWrite({ id: 'n', title: ' ', body: '' }, saved), 'none', 'blank rows wait')
  assert.equal(promptWrite({ id: 'n', title: 'New', body: '' }, saved), 'add')
  assert.equal(promptWrite({ id: 'p1', title: 'T', body: 'B' }, saved), 'none')
  assert.equal(promptWrite({ id: 'p1', title: 'T', body: 'B2' }, saved), 'update')
})

test("the Host's library wins, except rows still being written here", () => {
  const saved = [{ id: 'b', title: 'B', body: '' }, { id: 'a', title: 'A', body: '' }]
  const local = [{ id: 'a', title: 'A edited', body: '' }, { id: 'b', title: 'B', body: '' }, { id: 'new', title: '', body: '' }, { id: 'gone', title: 'G', body: '' }]
  assert.deepEqual(mergePromptRows(local, saved, new Set(['a'])).map((r) => [r.id, r.title]), [
    ['b', 'B'],
    ['a', 'A edited'],
    ['new', ''],
  ])
})
