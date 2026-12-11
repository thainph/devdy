// Unit tests for lib/runStream.ts: both `run:events` payload shapes, and local
// lines reading back from the log the way they are shown live.
// Run: node --test src/lib/__tests__/runStream.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { register } from 'node:module'

// streamEvents.ts imports siblings without an extension (Vite style); resolve
// those to `.ts` so Node's type stripping can load the module graph.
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
const { eventsOfBatch, localLineText } = await import('../runStream.ts')
const { parseStreamLogWindow } = await import('../streamEvents.ts')

test('a run:events payload is read in both shapes', () => {
  const events = [{ type: 'assistant' }, { type: 'result' }]
  assert.deepEqual(eventsOfBatch(events), events)
  assert.deepEqual(eventsOfBatch({ seq: 7, events }), events)
  assert.deepEqual(eventsOfBatch(JSON.parse('{"seq":8,"events":[{"type":"user"}]}')), [{ type: 'user' }])
  assert.deepEqual(eventsOfBatch(null), [])
  assert.deepEqual(eventsOfBatch({ seq: 9 }), [])
})

test('a local line is one line', () => {
  assert.equal(localLineText('Error: a\nb\r\nc\rd'), 'Error: a b c d')
  assert.equal(localLineText('plain'), 'plain')
})

test('a local error line reads back from the log as the entry shown live', () => {
  const text = localLineText("⚠ Couldn't send the permission answer for Bash: Error: no pipe\nretry.")
  // What `append_run_log_line(…, 'error', text)` writes, between stream records.
  const state = parseStreamLogWindow([
    JSON.stringify({ type: 'user', message: { role: 'user', content: 'hi' } }),
    `[stderr] ${text}`,
    '[log:warn] ⚠ The session is not reading its input',
  ])
  const tail = state.entries.slice(-2)
  assert.deepEqual(tail[0], { kind: 'error', text })
  assert.deepEqual(tail[1], { kind: 'log', level: 'warn', text: '⚠ The session is not reading its input' })
})

test('the budget notice the drain logs reads back as the entry shown live', () => {
  const line = '⚠ Budget reached: 100% of the subscription plan limit. New turns are blocked (override per turn to continue).'
  const state = parseStreamLogWindow([`[stderr] ${line}`])
  assert.deepEqual(state.entries, [{ kind: 'error', text: line }])
})
