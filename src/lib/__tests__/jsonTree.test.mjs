import { test } from 'node:test'
import assert from 'node:assert/strict'
import { buildJsonTree, flattenVisible, expandToLevel, search, parseJsonl, claudeEventType } from '../jsonTree.ts'

test('uses JSONPath quoting for unusual keys and array indices', () => {
  const root = buildJsonTree({ 'a b': 1, a: [2], 'x"y': 3 })
  assert.deepEqual(flattenVisible(root, new Set(['$', '$.a'])).map(n => n.path), ['$', '$["a b"]', '$.a', '$.a[0]', '$["x\\"y"]'])
})

test('flattens only expanded branches in document order', () => {
  const root = buildJsonTree({ a: { b: [1] }, c: { d: 2 } })
  assert.deepEqual(flattenVisible(root, new Set(['$', '$.a'])).map(n => n.path), ['$', '$.a', '$.a.b', '$.c'])
  assert.deepEqual(flattenVisible(root, new Set()).map(n => n.path), ['$'])
})

test('expands to requested level', () => {
  const root = buildJsonTree({ a: { b: [1] } })
  assert.deepEqual([...expandToLevel(root, 0)], [])
  assert.deepEqual([...expandToLevel(root, 1)], ['$'])
  assert.deepEqual([...expandToLevel(root, 2)], ['$', '$.a'])
})

test('searches keys and scalar values case-insensitively', () => {
  const root = buildJsonTree({ Needle: 'other', nested: ['A NEEDLE', 123] })
  assert.deepEqual(search(root, 'needle'), ['$.Needle', '$.nested[0]'])
  assert.deepEqual(search(root, '123'), ['$.nested[1]'])
  assert.deepEqual(search(root, ''), [])
})

test('parses JSONL with CRLF, an invalid line and trailing newline', () => {
  const lines = parseJsonl('{"type":"user"}\r\nbad\r\n42\r\n')
  assert.equal(lines.length, 3)
  assert.equal(lines[1].line, 2)
  assert.ok(lines[1].error)
  assert.equal(lines[2].value, 42)
})

test('recognizes supported Claude events only', () => {
  for (const type of ['assistant', 'user', 'system', 'result']) assert.equal(claudeEventType({ type }), type)
  assert.equal(claudeEventType({ type: 'other' }), null)
  assert.equal(claudeEventType(null), null)
})

test('does not enumerate children of a collapsed 100k-node branch', () => {
  let enumerations = 0
  const large = new Proxy(Array.from({ length: 100000 }, (_, i) => i), {
    ownKeys(target) { enumerations++; return Reflect.ownKeys(target) },
  })
  const start = performance.now()
  const root = buildJsonTree({ large })
  const visible = flattenVisible(root, new Set(['$']))
  assert.equal(visible.length, 2)
  assert.equal(visible[1].childCount, 100000)
  assert.equal(enumerations, 0)
  assert.ok(performance.now() - start < 5000)
})
