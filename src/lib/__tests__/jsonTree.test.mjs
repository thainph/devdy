import { test } from 'node:test'
import assert from 'node:assert/strict'
import { buildJsonTree, flattenVisible, expandToLevel, search, parseJsonl, claudeEventType } from '../jsonTree.ts'
test('expands lazily with escaped paths and searches', () => {
  const root = buildJsonTree({ 'a b': [{ name: 'needle' }], large: Array.from({ length: 100000 }, (_, i) => i) })
  assert.equal(flattenVisible(root, new Set()).length, 1)
  const expanded = expandToLevel(root, 2); assert.equal(expanded.has('$.large'), true)
  assert.deepEqual(search(buildJsonTree({ 'a b': [{ name: 'needle' }] }), 'needle'), ['$["a b"][0].name'])
})
test('parses JSONL errors and event types', () => { const lines = parseJsonl('{"type":"assistant"}\nno\n'); assert.equal(claudeEventType(lines[0].value), 'assistant'); assert.ok(lines[1].error); assert.equal(claudeEventType(null), null) })
