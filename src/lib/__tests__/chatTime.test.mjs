// Unit tests for chat timestamps: lib/chatTime.ts (day dividers, labels,
// durations) and the `ts` that lib/streamEvents.ts stamps on entries.
// Run: node --test src/lib/__tests__/chatTime.test.mjs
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
const { applyStreamEvent, createStreamState, parseStreamLogWindow, recordTs } = await import('../streamEvents.ts')
const { dayDividers, dayLabel, clockTime, turnDuration, dayKey } = await import('../chatTime.ts')

// Local-time constructors keep these independent of the machine's timezone.
const at = (y, mo, d, h = 12, mi = 0, s = 0) => new Date(y, mo - 1, d, h, mi, s).getTime()

// ── streamEvents timestamps ─────────────────────────────────────────────────

test('recordTs parses RFC 3339 and rejects junk', () => {
  assert.equal(recordTs({ timestamp: '2026-11-29T12:33:01.704Z' }), Date.UTC(2026, 10, 29, 12, 33, 1, 704))
  assert.equal(recordTs({ timestamp: 'nope' }), undefined)
  assert.equal(recordTs({}), undefined)
})

test('entries carry the record timestamp', () => {
  const s = createStreamState()
  applyStreamEvent(s, { type: 'user', message: { content: 'hi' }, timestamp: '2026-11-29T10:00:00.000Z' })
  applyStreamEvent(s, {
    type: 'assistant',
    timestamp: '2026-11-29T10:00:05.000Z',
    message: { content: [{ type: 'text', text: 'yo' }, { type: 'tool_use', id: 't1', name: 'Bash', input: {} }] },
  })
  assert.deepEqual(s.entries.map((e) => [e.kind, e.ts]), [
    ['user', Date.UTC(2026, 10, 29, 10, 0, 0)],
    ['text', Date.UTC(2026, 10, 29, 10, 0, 5)],
    ['tool', Date.UTC(2026, 10, 29, 10, 0, 5)],
  ])
})

test('live: a record without timestamp takes the receipt time', () => {
  const s = createStreamState()
  applyStreamEvent(s, { type: 'result', duration_ms: 1000 }, 1234)
  assert.equal(s.entries[0].ts, 1234)
  // An own timestamp wins over the fallback.
  applyStreamEvent(s, { type: 'user', message: { content: 'x' }, timestamp: '2026-11-29T10:00:00.000Z' }, 1)
  assert.equal(s.entries[1].ts, Date.UTC(2026, 10, 29, 10))
})

test('saved log: untimed typed user message borrows the NEXT timestamp; result the last one', () => {
  const lines = [
    JSON.stringify({ type: 'user', message: { content: 'old prompt' } }),
    JSON.stringify({ type: 'system', subtype: 'init', model: 'claude-opus-5-5' }),
    JSON.stringify({ type: 'assistant', timestamp: '2026-11-29T10:00:03.000Z', message: { content: [{ type: 'text', text: 'a' }] } }),
    JSON.stringify({ type: 'assistant', timestamp: '2026-11-29T10:00:09.000Z', message: { content: [{ type: 'text', text: 'b' }] } }),
    JSON.stringify({ type: 'result', duration_ms: 9000 }),
  ]
  const { entries } = parseStreamLogWindow(lines)
  const user = entries.find((e) => e.kind === 'user')
  const result = entries.find((e) => e.kind === 'result')
  assert.equal(user.ts, Date.UTC(2026, 10, 29, 10, 0, 3))
  assert.equal(result.ts, Date.UTC(2026, 10, 29, 10, 0, 9))
  assert.equal(result.model, 'claude-opus-5-5')
})

test('saved log: a trailing untimed user message stays untimed', () => {
  const lines = [
    JSON.stringify({ type: 'assistant', timestamp: '2026-11-29T10:00:03.000Z', message: { content: [{ type: 'text', text: 'a' }] } }),
    JSON.stringify({ type: 'user', message: { content: 'last' } }),
  ]
  const { entries } = parseStreamLogWindow(lines)
  assert.equal(entries[1].kind, 'user')
  assert.equal(entries[1].ts, undefined)
})

test('result model: own field, then seed model for a tail window', () => {
  const s = createStreamState()
  applyStreamEvent(s, { type: 'result', model: 'gpt-5.2-codex' })
  assert.equal(s.entries[0].model, 'gpt-5.2-codex')
  const { entries } = parseStreamLogWindow([JSON.stringify({ type: 'result' })], { seedModel: 'claude-sonnet-5-5' })
  assert.equal(entries[0].model, 'claude-sonnet-5-5')
})

// ── chatTime ────────────────────────────────────────────────────────────────

test('dayDividers: first timed item and every day change', () => {
  const items = [
    { key: 'a' }, // untimed: no divider, doesn't count as "first"
    { key: 'b', ts: at(2026, 11, 27, 9) },
    { key: 'c', ts: at(2026, 11, 27, 23, 59) },
    { key: 'd' },
    { key: 'e', ts: at(2026, 11, 28, 0, 1) },
    { key: 'f', ts: at(2026, 11, 29, 8) },
    { key: 'g', ts: at(2026, 11, 29, 9) },
  ]
  assert.deepEqual([...dayDividers(items).keys()], ['b', 'e', 'f'])
  assert.equal(dayDividers(items).get('e'), at(2026, 11, 28, 0, 1))
  assert.equal(dayDividers([]).size, 0)
  // A precomputed `day` is used as-is (callers cache it per entry).
  const withDay = items.map((it) => (it.ts === undefined ? it : { ...it, day: dayKey(it.ts) }))
  assert.deepEqual([...dayDividers(withDay).keys()], ['b', 'e', 'f'])
})

test('dayLabel: today, yesterday, weekday + dd/mm, year when different', () => {
  const now = at(2026, 11, 29, 15)
  assert.deepEqual(dayLabel(at(2026, 11, 29, 0, 0), now, 'en-US'), { kind: 'today' })
  assert.deepEqual(dayLabel(at(2026, 11, 28, 23, 59), now, 'en-US'), { kind: 'yesterday' })
  assert.deepEqual(dayLabel(at(2026, 11, 27), now, 'en-US'), { kind: 'date', text: 'Friday, 27/11' })
  assert.deepEqual(dayLabel(at(2025, 3, 5), now, 'en-US'), { kind: 'date', text: 'Wednesday, 05/03/2025' })
  // Yesterday across a month boundary.
  assert.deepEqual(dayLabel(at(2026, 11, 30), at(2026, 12, 1, 8), 'en-US'), { kind: 'yesterday' })
  assert.match(dayLabel(at(2026, 11, 27), now, 'vi-VN').text, /, 27\/11$/)
})

test('clockTime and dayKey', () => {
  assert.equal(clockTime(at(2026, 11, 29, 7, 5, 59)), '07:05')
  assert.equal(dayKey(at(2026, 1, 2, 23)), 20260102)
})

test('turnDuration', () => {
  assert.equal(turnDuration(undefined), '')
  assert.equal(turnDuration(850), '850ms')
  assert.equal(turnDuration(4200), '4.2s')
  assert.equal(turnDuration(42_000), '42s')
  assert.equal(turnDuration(125_000), '2m 05s')
  assert.equal(turnDuration(3_720_000), '1h 02m')
})
