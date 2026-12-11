// Unit tests for lib/deliverAfterTurn.ts: a follow-up that raced the end of
// its run's turn is delivered with a resume, never dropped.
// Run: node --test src/lib/__tests__/deliverAfterTurn.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'

const { deliverAfterTurn, isTurnEndedSend } = await import('../deliverAfterTurn.ts')

const ALREADY = new Error('Run is already active')
const ENDED = new Error('run does not accept follow-up input')

test('the refusals of a turn that ended under the send are recognised', () => {
  assert.ok(isTurnEndedSend(ENDED))
  assert.ok(isTurnEndedSend('run not active'))
  assert.ok(isTurnEndedSend(new Error('run is not accepting input')))
  assert.ok(!isTurnEndedSend(new Error('Budget exceeded')))
})

test('waits for the turn to end, then resumes and sends', async () => {
  const calls = []
  let registered = 3 // the ending turn unregisters after three tries
  await deliverAfterTurn(
    async () => {
      calls.push('resume')
      if (registered-- > 0) throw ALREADY
    },
    async () => {
      calls.push('send')
      if (registered >= 0) throw ENDED // still parking: no input
    },
    { sleep: async () => {} },
  )
  assert.deepEqual(calls.slice(-2), ['resume', 'send'])
  assert.equal(calls.filter((c) => c === 'send').length, 4)
})

test('a run resumed elsewhere meanwhile just takes the message', async () => {
  const calls = []
  await deliverAfterTurn(
    async () => { calls.push('resume'); throw ALREADY },
    async () => { calls.push('send') },
    { sleep: async () => {} },
  )
  assert.deepEqual(calls, ['resume', 'send'])
})

test('anything else fails loudly, and so does a turn that never ends', async () => {
  await assert.rejects(
    deliverAfterTurn(async () => { throw new Error('Budget exceeded') }, async () => {}, { sleep: async () => {} }),
    /Budget exceeded/,
  )
  let t = 0
  await assert.rejects(
    deliverAfterTurn(async () => { throw ALREADY }, async () => { throw ENDED }, {
      waitMs: 1000,
      now: () => (t += 400),
      sleep: async () => {},
    }),
    /already active/,
  )
})
