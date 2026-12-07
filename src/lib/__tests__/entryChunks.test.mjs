// Unit tests for lib/entryChunks.ts (StreamLog's chunked rendering).
// Run: node --test src/lib/__tests__/entryChunks.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'

const { chunkEntries } = await import('../entryChunks.ts')

const mk = (n, tag = 'e') => Array.from({ length: n }, (_, i) => ({ id: `${tag}${i}` }))
const flat = (chunks) => chunks.flatMap((c) => c.items)
function covers(list, chunks) {
  assert.deepEqual(flat(chunks), list)
  let start = 0
  for (const c of chunks) {
    assert.equal(c.start, start)
    start += c.items.length
  }
  assert.equal(new Set(chunks.map((c) => c.key)).size, chunks.length, 'unique keys')
}

test('chunks a fresh list into fixed sizes', () => {
  const list = mk(7)
  const chunks = chunkEntries(list, [], 3)
  covers(list, chunks)
  assert.deepEqual(chunks.map((c) => c.items.length), [3, 3, 1])
})

test('appending keeps settled chunks and grows the open one under its key', () => {
  const list = mk(7)
  const a = chunkEntries(list, [], 3)
  const grown = [...list, { id: 'x' }]
  const b = chunkEntries(grown, a, 3)
  covers(grown, b)
  assert.equal(b[0], a[0])
  assert.equal(b[1], a[1])
  assert.notEqual(b[2], a[2])
  assert.equal(b[2].key, a[2].key)
  const more = [...grown, { id: 'y' }, { id: 'z' }]
  const c = chunkEntries(more, b, 3)
  covers(more, c)
  assert.equal(c[2].key, a[2].key)
  assert.deepEqual(c.map((x) => x.items.length), [3, 3, 3, 1])
})

test('replacing the last entry only rebuilds the last chunk', () => {
  const list = mk(8)
  const a = chunkEntries(list, [], 3)
  const next = list.slice()
  next[7] = { id: 'e7-new' }
  const b = chunkEntries(next, a, 3)
  covers(next, b)
  assert.equal(b[0], a[0])
  assert.equal(b[1], a[1])
  assert.equal(b[2].key, a[2].key)
})

test('a replaced entry in a settled chunk rebuilds only that chunk, same key', () => {
  const list = mk(9)
  const a = chunkEntries(list, [], 3)
  const next = list.slice()
  next[4] = { id: 'tool-with-result' }
  const b = chunkEntries(next, a, 3)
  covers(next, b)
  assert.equal(b[0], a[0])
  assert.notEqual(b[1], a[1])
  assert.equal(b[1].key, a[1].key)
  assert.equal(b[2], a[2])
})

test('prepending older history keeps the old chunks, shifted', () => {
  const list = mk(6)
  const a = chunkEntries(list, [], 3)
  const older = mk(4, 'o')
  const next = [...older, ...list]
  const b = chunkEntries(next, a, 3)
  covers(next, b)
  assert.deepEqual(b.map((c) => c.items.length), [1, 3, 3, 3])
  assert.equal(b[2].items, a[0].items)
  assert.equal(b[2].key, a[0].key)
  assert.equal(b[2].start, 4)
  assert.equal(b[3].key, a[1].key)
})

test('another list starts over', () => {
  const a = chunkEntries(mk(5), [], 3)
  const other = mk(4, 'z')
  const b = chunkEntries(other, a, 3)
  covers(other, b)
  assert.ok(b.every((c) => !a.some((p) => p.key === c.key)))
})

test('a shrunk list is still covered exactly', () => {
  const list = mk(9)
  const a = chunkEntries(list, [], 3)
  const next = list.slice(0, 5)
  covers(next, chunkEntries(next, a, 3))
  covers([], chunkEntries([], a, 3))
})

test('a replaced first entry keeps the chunk layout', () => {
  const list = mk(7)
  const a = chunkEntries(list, [], 3)
  const next = list.slice()
  next[0] = { id: 'e0-new' }
  const b = chunkEntries(next, a, 3)
  covers(next, b)
  assert.equal(b[0].key, a[0].key)
  assert.equal(b[1], a[1])
})
