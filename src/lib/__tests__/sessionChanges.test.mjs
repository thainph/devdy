// Unit tests for lib/sessionChanges.ts (Remote Control "Changed files" sheet
// and the controller's line-aware file matcher).
// Run: node --test src/lib/__tests__/sessionChanges.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  changeTotals, isMarkdownPath, lineAwareMatcher, patchParts, sessionChanges, splitLineRef,
} from '../sessionChanges.ts'

const tool = (name, input, isError = false) => ({ kind: 'tool', name, input, result: { is_error: isError } })

test('claude Edit / MultiEdit / Write are counted per file', () => {
  const changes = sessionChanges([
    tool('Edit', { file_path: '/p/a.ts', old_string: 'x\ny', new_string: 'x\nz\nw' }),
    tool('Read', { file_path: '/p/b.ts' }),
    tool('MultiEdit', { file_path: '/p/a.ts', edits: [{ old_string: 'q', new_string: '' }] }),
    tool('Write', { file_path: '/p/new.md', content: 'one\ntwo\n' }),
    tool('Edit', { file_path: '/p/failed.ts', old_string: 'a', new_string: 'b' }, true),
  ])
  assert.deepEqual(changes.map((c) => c.path), ['/p/a.ts', '/p/new.md'])
  const a = changes[0]
  assert.equal(a.count, 2)
  assert.equal(a.parts.length, 2)
  assert.deepEqual([a.added, a.removed], [2, 2])
  assert.deepEqual([changes[1].added, changes[1].removed], [2, 0])
  assert.deepEqual(changeTotals(changes), { added: 4, removed: 2 })
})

test('codex fileChange spans several files', () => {
  const changes = sessionChanges([
    tool('Edit', {
      changes: [
        { path: 'src/x.rs', kind: 'update', diff: '@@ -1,2 +1,2 @@\n a\n-b\n+c\n' },
        { path: 'src/y.rs', kind: 'add', diff: 'fn y() {}' },
      ],
    }),
  ])
  assert.deepEqual(changes.map((c) => [c.path, c.added, c.removed]), [['src/x.rs', 1, 1], ['src/y.rs', 1, 0]])
})

test('apply_patch text is split by file', () => {
  const patch = [
    '*** Begin Patch',
    '*** Update File: a.py',
    '@@',
    ' keep',
    '-old',
    '+new',
    '*** Add File: b.py',
    '+print(1)',
    '+print(2)',
    '*** Delete File: c.py',
    '*** End Patch',
  ].join('\n')
  assert.deepEqual(patchParts(patch), [
    { before: 'keep\nold', after: 'keep\nnew', path: 'a.py' },
    { before: '', after: 'print(1)\nprint(2)', path: 'b.py' },
  ])
  const changes = sessionChanges([tool('Edit', { input: patch })])
  assert.deepEqual(changes.map((c) => [c.path, c.added, c.removed]), [['a.py', 1, 1], ['b.py', 2, 0], ['c.py', 0, 0]])
})

test('splitLineRef', () => {
  assert.deepEqual(splitLineRef('src/a.ts:42'), { path: 'src/a.ts', line: 42 })
  assert.deepEqual(splitLineRef('src/a.ts:42-50'), { path: 'src/a.ts', line: 42 })
  assert.deepEqual(splitLineRef('src/a.ts:42:7'), { path: 'src/a.ts', line: 42 })
  assert.deepEqual(splitLineRef('src/a.ts#L9'), { path: 'src/a.ts', line: 9 })
  assert.deepEqual(splitLineRef('/abs/a.ts'), { path: '/abs/a.ts', line: null })
})

test('lineAwareMatcher keeps the line suffix', () => {
  const m = lineAwareMatcher(['src/lib/a.ts', 'README.md'])
  assert.equal(m('a.ts'), 'src/lib/a.ts')
  assert.equal(m('src/lib/a.ts:12'), 'src/lib/a.ts:12')
  assert.equal(m('lib/a.ts:12-20'), 'src/lib/a.ts:12')
  assert.equal(m('nope.ts:3'), null)
  assert.equal(m('README.md'), 'README.md')
})

test('isMarkdownPath', () => {
  assert.ok(isMarkdownPath('docs/X.MD'))
  assert.ok(!isMarkdownPath('a.ts'))
})

test('a re-derivation reuses each edit\'s parsed parts and counts', () => {
  const edit = tool('Edit', { file_path: 'a.ts', old_string: 'x\ny', new_string: 'x\nz\nw' })
  const first = sessionChanges([edit])
  // The same tool input, now with its result attached (a replaced entry).
  const again = sessionChanges([{ ...edit, result: { is_error: false } }])
  assert.equal(again[0].parts[0], first[0].parts[0])
  assert.deepEqual(again.map((c) => [c.added, c.removed]), [[2, 1]])
})
