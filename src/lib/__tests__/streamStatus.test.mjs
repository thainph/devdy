// Tests for src/lib/streamStatus.ts (the live status line of a running turn)
// Run: node --test src/lib/__tests__/streamStatus.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { streamStatus, elapsedSeconds, compactTokens } from '../streamStatus.ts'

const pending = (name, input = {}) => ({ kind: 'tool', name, input })

test('no entry yet: thinking', () => {
  assert.deepEqual(streamStatus(undefined, false), { kind: 'thinking' })
})

test('awaiting input: waiting for permission', () => {
  assert.deepEqual(streamStatus(pending('Bash', { command: 'ls' }), true), { kind: 'permission' })
})

test('awaiting input on a question: waiting for an answer', () => {
  assert.deepEqual(streamStatus(pending('AskUserQuestion'), true), { kind: 'question' })
})

test('reading a file names its base name', () => {
  assert.deepEqual(streamStatus(pending('Read', { file_path: '/repo/src/components/StreamText.vue' }), false), {
    kind: 'reading', target: 'StreamText.vue',
  })
})

test('editing vs writing a file', () => {
  assert.deepEqual(streamStatus(pending('Edit', { file_path: '/a/b.ts' }), false), { kind: 'editing', target: 'b.ts' })
  assert.deepEqual(streamStatus(pending('Write', { file_path: '/a/c.ts' }), false), { kind: 'writing', target: 'c.ts' })
})

test('running a command: one line, clipped', () => {
  const s = streamStatus(pending('Bash', { command: 'pnpm   test\n-- src/lib' }), false)
  assert.deepEqual(s, { kind: 'running', target: 'pnpm test -- src/lib' })
  const long = streamStatus(pending('Bash', { command: 'x'.repeat(200) }), false)
  assert.equal(long.target.length, 48)
  assert.ok(long.target.endsWith('…'))
})

test('searching shows the pattern', () => {
  assert.deepEqual(streamStatus(pending('Grep', { pattern: 'REVEAL_MS' }), false), { kind: 'searching', target: 'REVEAL_MS' })
})

test('web: search vs fetch a host', () => {
  assert.deepEqual(streamStatus(pending('WebSearch', { query: 'x' }), false), { kind: 'webSearch' })
  assert.deepEqual(streamStatus(pending('WebFetch', { url: 'https://example.com/a/b' }), false), {
    kind: 'fetching', target: 'example.com',
  })
})

test('an agent shows its description', () => {
  assert.deepEqual(streamStatus(pending('Task', { description: 'Review the diff' }), false), {
    kind: 'agent', target: 'Review the diff',
  })
})

test('an MCP tool shows its action name', () => {
  assert.deepEqual(streamStatus(pending('mcp__devdy__notes_list'), false), { kind: 'tool', target: 'notes_list' })
})

test('a finished tool: back to thinking', () => {
  assert.deepEqual(streamStatus({ kind: 'tool', name: 'Read', input: {}, result: { content: '' } }, false), { kind: 'thinking' })
})

test('streaming text: writing the answer', () => {
  assert.deepEqual(streamStatus({ kind: 'text', streaming: true }, false), { kind: 'answering' })
  assert.deepEqual(streamStatus({ kind: 'text' }, false), { kind: 'thinking' })
})

test('elapsedSeconds floors and never goes negative', () => {
  assert.equal(elapsedSeconds(1000, 3999), 2)
  assert.equal(elapsedSeconds(5000, 1000), 0)
})

test('compactTokens', () => {
  assert.equal(compactTokens(950), '950')
  assert.equal(compactTokens(1000), '1k')
  assert.equal(compactTokens(1234), '1.2k')
  assert.equal(compactTokens(45_200), '45k')
  assert.equal(compactTokens(1_250_000), '1.3M')
})
