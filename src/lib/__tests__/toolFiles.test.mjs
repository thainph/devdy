// Unit tests for lib/toolFiles.ts: the changed-files list of a session.
// Run: node --test src/lib/__tests__/toolFiles.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { changedFiles, toolFileTargets, writeActionOf } from '../toolFiles.ts'

const tool = (name, input, result) => ({ kind: 'tool', id: name, name, input, ...(result ? { result } : {}) })

test('writeActionOf: only writing tools count', () => {
  assert.equal(writeActionOf('Write'), 'write')
  assert.equal(writeActionOf('Edit'), 'edit')
  assert.equal(writeActionOf('MultiEdit'), 'edit')
  assert.equal(writeActionOf('NotebookEdit'), 'edit')
  assert.equal(writeActionOf('Read'), null)
  assert.equal(writeActionOf('Grep'), null)
})

test('changedFiles groups touches per file, strongest action wins', () => {
  const files = changedFiles([
    { kind: 'text', text: 'hi' },
    tool('Edit', { file_path: 'src/lib/a.ts' }),
    tool('Read', { file_path: 'src/lib/b.ts' }),
    tool('Grep', { path: 'src' }),
    tool('Write', { file_path: 'src/lib/a.ts' }),
    tool('Edit', { file_path: 'src/lib/a.ts' }),
    tool('Write', { file_path: 'README.md' }),
  ])
  assert.deepEqual(files, [
    { path: 'src/lib/a.ts', name: 'a.ts', dir: 'src/lib', action: 'write', count: 3 },
    { path: 'README.md', name: 'README.md', dir: '', action: 'write', count: 1 },
  ])
})

test('changedFiles skips failed writes and keeps pending ones', () => {
  const files = changedFiles([
    tool('Edit', { file_path: 'x.ts' }, { content: 'denied', is_error: true }),
    tool('Edit', { file_path: 'y.ts' }),
  ])
  assert.deepEqual(files.map((f) => f.path), ['y.ts'])
})

test('changedFiles reads Codex multi-file payloads', () => {
  const files = changedFiles([
    tool('Edit', { changes: [{ path: 'a/one.rs' }, { path: 'a/two.rs' }] }),
    tool('Edit', { input: '*** Begin Patch\n*** Update File: a/one.rs\n*** End Patch' }),
  ])
  assert.deepEqual(files.map((f) => [f.path, f.count]), [['a/one.rs', 2], ['a/two.rs', 1]])
  assert.deepEqual(toolFileTargets({ file_path: ' p ' }), ['p'])
})

test('toolFileTargets is computed once per input object', () => {
  const input = { input: '*** Begin Patch\n*** Update File: a.ts\n@@\n-x\n+y\n*** End Patch' }
  const first = toolFileTargets(input)
  assert.deepEqual(first, ['a.ts'])
  assert.equal(toolFileTargets(input), first)
  assert.deepEqual(toolFileTargets(null), [])
})
