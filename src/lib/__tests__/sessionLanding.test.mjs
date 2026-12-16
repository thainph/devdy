// Tests for src/lib/sessionLanding.ts
// Run: node --test src/lib/__tests__/sessionLanding.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { RETURN_WINDOW_MS, shouldReturn, tailMark } from '../sessionLanding.ts'

const user = (text) => ({ kind: 'user', text })
const text = (t, extra = {}) => ({ kind: 'text', text: t, ...extra })
const tool = (id) => ({ kind: 'tool', id, name: 'Bash', input: {} })

const base = { leftAt: 1000, leftTail: 'a', tail: 'a', waiting: false, now: 2000 }

test('returns to the position shortly after leaving when nothing changed', () => {
  assert.equal(shouldReturn(base), true)
  assert.equal(shouldReturn({ ...base, now: base.leftAt + RETURN_WINDOW_MS }), true)
})

test('opens at the newest output after the return window', () => {
  assert.equal(shouldReturn({ ...base, now: base.leftAt + RETURN_WINDOW_MS + 1 }), false)
})

test('opens at the newest output when content came in, or that is unknown', () => {
  assert.equal(shouldReturn({ ...base, tail: 'b' }), false)
  assert.equal(shouldReturn({ ...base, leftTail: undefined }), false)
  assert.equal(shouldReturn({ ...base, leftTail: null, tail: null }), false)
})

test('opens at the newest output when the session waits for the user', () => {
  assert.equal(shouldReturn({ ...base, waiting: true }), false)
})

test('tailMark: the same for a live turn and its log', () => {
  const live = [user('hi'), tool('t1'), text('Done.', { streaming: false, ts: 5 })]
  const log = [user('hi'), tool('t1'), { kind: 'thinking', text: 'x' }, text('Done.\n', { ts: 9 }), { kind: 'result', text: '', is_error: false }]
  assert.equal(tailMark(live), tailMark(log))
})

test('tailMark: not affected by older entries paged in above', () => {
  const tail = [user('1'), text('2'), user('3'), text('4'), tool('5')]
  assert.equal(tailMark([user('old'), text('older'), ...tail]), tailMark(tail))
})

test('tailMark: changes with a new prompt, answer, tool call or streamed text', () => {
  const at = [user('continue'), tool('t1'), text('Done.')]
  const mark = tailMark(at)
  assert.notEqual(tailMark([...at, user('continue')]), mark)
  assert.notEqual(tailMark([...at, user('continue'), text('Done.')]), mark)
  assert.notEqual(tailMark([...at, tool('t2')]), mark)
  assert.notEqual(tailMark([...at.slice(0, 2), text('Done. And more')]), mark)
})

test('tailMark: null without content', () => {
  assert.equal(tailMark([]), null)
  assert.equal(tailMark([{ kind: 'log', level: 'info', text: 'x' }]), null)
})
