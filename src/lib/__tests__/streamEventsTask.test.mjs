// Background-task notifications are markers, not user bubbles.
// Run: node --test src/lib/__tests__/streamEventsTask.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { register } from 'node:module'

register(
  'data:text/javascript,' +
    encodeURIComponent(`
      export async function resolve(spec, ctx, next) {
        try { return await next(spec, ctx) } catch (e) {
          if (spec.startsWith('.') && !/\\.[cm]?[jt]s$/.test(spec)) return next(spec + '.ts', ctx)
          throw e
        }
      }`),
)
const { applyStreamEvent, createStreamState } = await import('../streamEvents.ts')

const NOTE =
  '<task-notification>\n<task-id>b1</task-id>\n<output-file>/tmp/b1.output</output-file>\n<status>completed</status>\n' +
  '<summary>Background command "Wait for CI" completed (exit code 0)</summary>\n</task-notification>'
const SUMMARY = 'Background command "Wait for CI" completed (exit code 0)'

const entryOf = (content, extra = {}) => {
  const state = createStreamState()
  applyStreamEvent(state, { type: 'user', message: { role: 'user', content }, ...extra })
  assert.equal(state.entries.length, 1)
  return state.entries[0]
}

test('a notification is recognised by its text alone (older logs)', () => {
  const marker = { kind: 'injected', source: 'task', label: SUMMARY, text: `${SUMMARY}\n\n\`/tmp/b1.output\`` }
  assert.deepEqual(entryOf(NOTE), marker)
  assert.deepEqual(entryOf([{ type: 'text', text: NOTE }]), marker)
})

test('a notification cut short by the turn navigator is still one', () => {
  assert.equal(entryOf(NOTE.slice(0, 120)).source, 'task')
})

test('origin decides when present', () => {
  assert.equal(entryOf('anything', { origin: { kind: 'task-notification' } }).source, 'task')
  assert.equal(entryOf(NOTE, { origin: { kind: 'human' } }).kind, 'user')
})

test('a user quoting a notification stays a user message', () => {
  assert.equal(entryOf(`what is this?\n${NOTE}`).kind, 'user')
  assert.equal(entryOf(`${NOTE}\nwhat is this?`).kind, 'user')
})
