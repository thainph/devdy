// Tests for src/lib/toolSummary.ts (folding a finished run of tool steps)
// Run: node --test src/lib/__tests__/toolSummary.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  toolCategory, isStep, stepRunBefore, stepRunAround, isFoldableRun, summarizeTools, joinSummary,
} from '../toolSummary.ts'

const ok = { content: '', is_error: false }
const tool = (name, input = {}, result = ok) => ({ kind: 'tool', name, input, result })
const text = () => ({ kind: 'text', text: 'x' })
const thinking = () => ({ kind: 'thinking', text: 'hm' })

test('toolCategory: maps tool names case-insensitively', () => {
  assert.equal(toolCategory('Read'), 'read')
  assert.equal(toolCategory('Grep'), 'search')
  assert.equal(toolCategory('glob'), 'search')
  assert.equal(toolCategory('MultiEdit'), 'edit')
  assert.equal(toolCategory('Write'), 'edit')
  assert.equal(toolCategory('Bash'), 'run')
  assert.equal(toolCategory('WebFetch'), 'web')
  assert.equal(toolCategory('Task'), 'agent')
  assert.equal(toolCategory('mcp__devdy__notes_list'), 'mcp')
  assert.equal(toolCategory('TodoWrite'), 'todo')
  assert.equal(toolCategory('Whatever'), 'other')
  assert.equal(toolCategory(''), 'other')
})

test('isStep: tools and thinking are steps', () => {
  assert.equal(isStep(tool('Read')), true)
  assert.equal(isStep(thinking()), true)
  assert.equal(isStep(text()), false)
})

test('stepRunBefore: the run ending right before an index', () => {
  const list = [text(), thinking(), tool('Read'), tool('Bash'), text()]
  assert.deepEqual(stepRunBefore(list, 4), { start: 1, end: 4 })
  assert.equal(stepRunBefore(list, 1), null)
  assert.equal(stepRunBefore(list, 0), null)
})

test('stepRunAround: extends both ways from a step', () => {
  const list = [text(), tool('Read'), tool('Bash'), thinking(), text()]
  assert.deepEqual(stepRunAround(list, 2), { start: 1, end: 4 })
  assert.equal(stepRunAround(list, 0), null)
})

test('isFoldableRun: two answered tools followed by chat fold', () => {
  const list = [tool('Read'), tool('Bash'), text()]
  assert.equal(isFoldableRun(list, 0, 2, () => false), true)
})

test('isFoldableRun: a run still at the end of the log does not fold', () => {
  const list = [tool('Read'), tool('Bash')]
  assert.equal(isFoldableRun(list, 0, 2, () => false), false)
})

test('isFoldableRun: a single tool does not fold', () => {
  const list = [thinking(), tool('Read'), text()]
  assert.equal(isFoldableRun(list, 0, 2, () => false), false)
})

test('isFoldableRun: a pending or failed tool keeps the run open', () => {
  assert.equal(isFoldableRun([tool('Read'), tool('Bash', {}, null), text()], 0, 2, () => false), false)
  assert.equal(isFoldableRun([tool('Read'), tool('Bash', {}, { content: '', is_error: true }), text()], 0, 2, () => false), false)
})

test('isFoldableRun: a tool the reader opened keeps the run open', () => {
  const opened = tool('Bash')
  const list = [tool('Read'), opened, text()]
  assert.equal(isFoldableRun(list, 0, 2, (e) => e === opened), false)
})

test('isFoldableRun: todo updates do not count toward the two tools', () => {
  // The summary leaves todos out: folding these would leave an empty label.
  assert.equal(isFoldableRun([tool('TodoWrite'), tool('TodoWrite'), text()], 0, 2, () => false), false)
  assert.equal(isFoldableRun([tool('TodoWrite'), tool('Read'), text()], 0, 2, () => false), false)
  assert.equal(isFoldableRun([tool('TodoWrite'), tool('Read'), tool('Bash'), text()], 0, 3, () => false), true)
})

test('isFoldableRun: a pending todo update still keeps the run open', () => {
  const list = [tool('TodoWrite', {}, null), tool('Read'), tool('Bash'), text()]
  assert.equal(isFoldableRun(list, 0, 3, () => false), false)
})

test('summarizeTools: one part per category, in order of first appearance', () => {
  const list = [
    tool('Read', { file_path: '/a.ts' }),
    thinking(),
    tool('Grep', { pattern: 'x' }),
    tool('Edit', { file_path: '/a.ts' }),
    tool('Bash', { command: 'pnpm test' }),
    tool('Read', { file_path: '/b.ts' }),
    tool('Bash', { command: 'ls' }),
  ]
  assert.deepEqual(summarizeTools(list), [
    { category: 'read', count: 2 },
    { category: 'search', count: 1 },
    { category: 'edit', count: 1 },
    { category: 'run', count: 2 },
  ])
})

test('summarizeTools: reading the same file twice counts one file', () => {
  const list = [tool('Read', { file_path: '/a.ts' }), tool('Read', { file_path: '/a.ts' })]
  assert.deepEqual(summarizeTools(list), [{ category: 'read', count: 1 }])
})

test('summarizeTools: a read without a known path still counts', () => {
  const list = [tool('Read', {}), tool('Read', {})]
  assert.deepEqual(summarizeTools(list), [{ category: 'read', count: 2 }])
})

test('summarizeTools: todo updates are left out', () => {
  const list = [tool('TodoWrite', { todos: [] }), tool('Bash', { command: 'ls' })]
  assert.deepEqual(summarizeTools(list), [{ category: 'run', count: 1 }])
})

test('joinSummary: joins, wraps and capitalises the first letter', () => {
  assert.equal(joinSummary(['read 1 file', 'ran 2 commands'], ', ', (l) => l), 'Read 1 file, ran 2 commands')
  assert.equal(joinSummary(['đọc 1 file'], ', ', (l) => `đã ${l}`), 'Đã đọc 1 file')
  assert.equal(joinSummary([], ', ', (l) => l), '')
})
