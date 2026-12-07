// Unit tests for lib/entryCache.ts (per-entry memo + the incremental end scan
// StreamLog uses to initialise new tool cards).
// Run: node --test src/lib/__tests__/entryCache.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'

const { memoByEntry, memoOnTools, stableList, unseenAtEnds } = await import('../entryCache.ts')

test('memoByEntry derives once per object, again for a replacement', () => {
  let calls = 0
  const len = memoByEntry((e) => {
    calls++
    return e.text.length
  })
  const a = { text: 'abc' }
  assert.equal(len(a), 3)
  assert.equal(len(a), 3)
  assert.equal(calls, 1)
  assert.equal(len({ ...a, text: 'abcd' }), 4)
  assert.equal(calls, 2)
})

test('memoByEntry caches falsy results too', () => {
  let calls = 0
  const none = memoByEntry(() => {
    calls++
    return null
  })
  const a = {}
  none(a)
  none(a)
  assert.equal(calls, 1)
})

test('unseenAtEnds: nothing seen visits every item once', () => {
  assert.deepEqual(unseenAtEnds([1, 2, 3], () => false), [0, 1, 2])
  assert.deepEqual(unseenAtEnds([], () => false), [])
})

test('unseenAtEnds: only the new runs at the head and tail', () => {
  const seen = new Set(['c', 'd', 'e'])
  const list = ['a', 'b', 'c', 'x', 'd', 'e', 'f', 'g']
  // 'x' sits between seen items, so it is not visited.
  assert.deepEqual(unseenAtEnds(list, (k) => seen.has(k)), [0, 1, 7, 6])
})

test('unseenAtEnds: everything seen visits nothing', () => {
  assert.deepEqual(unseenAtEnds(['a', 'b'], () => true), [])
})

test('memoOnTools re-derives only when a tool entry or an argument changes', () => {
  let calls = 0
  const count = memoOnTools((entries, live) => {
    calls++
    return { n: entries.filter((e) => e.kind === 'tool').length, live }
  })
  const tool = { kind: 'tool', name: 'Bash' }
  const log = [{ kind: 'user' }, tool, { kind: 'text', text: 'a' }]
  const first = count(log, true)
  // A streamed text delta: the text entry is replaced, the tools are not.
  assert.equal(count([log[0], tool, { kind: 'text', text: 'ab' }], true), first)
  assert.equal(calls, 1)
  // The tool's result landed (entry replaced).
  const done = { ...tool, result: { content: '', is_error: false } }
  assert.notEqual(count([log[0], done, log[2]], true), first)
  assert.equal(calls, 2)
  count([log[0], done, log[2]], false)
  assert.equal(calls, 3)
})

test('stableList keeps the previous array while its items are the same', () => {
  const prev = [{ a: 1 }, { a: 2 }]
  assert.equal(stableList(prev, [prev[0], prev[1]]), prev)
  const next = [prev[0], { a: 2 }]
  assert.equal(stableList(prev, next), next)
  assert.equal(stableList(prev, next, (x, y) => x.a === y.a), prev)
  assert.equal(stableList(undefined, next), next)
})
