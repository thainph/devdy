// Unit tests for lib/syncedResource.ts
// Run: node --test src/lib/__tests__/syncedResource.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { createSyncedResource } from '../syncedResource.ts'

const tick = () => new Promise((r) => setTimeout(r, 0))

/** A backend holding `{ a, b }` whose every answer is released by hand. */
function setup(initial = { a: 'off', b: 'off' }) {
  let stored = { ...initial }
  const reads = []
  const sends = []
  const seen = []
  const res = createSyncedResource(
    () => new Promise((resolve, reject) => {
      const value = { ...stored } // what the backend held when it was asked
      reads.push({ ok: () => resolve(value), fail: () => reject(new Error('read')) })
    }),
    (v) => seen.push(v),
  )
  const set = (key, value) => res.write((v) => ({ ...v, [key]: value }), () => new Promise((resolve, reject) => {
    sends.push({
      what: `${key}=${value}`,
      ok: () => { stored = { ...stored, [key]: value }; resolve() },
      fail: () => reject(new Error(`refused ${key}=${value}`)),
    })
  }))
  return { res, set, reads, sends, seen, shown: () => seen.at(-1), stored: () => stored }
}

async function loaded(initial) {
  const s = setup(initial)
  const p = s.res.load()
  s.reads[0].ok()
  await p
  return s
}

test('writes go out one at a time, in order, and show at once', async () => {
  const s = await loaded()
  const p1 = s.set('a', 'read')
  const p2 = s.set('a', 'full')
  assert.equal(s.shown().a, 'full')
  await tick()
  assert.deepEqual(s.sends.map((x) => x.what), ['a=read'])
  s.sends[0].ok()
  await p1
  assert.equal(s.shown().a, 'full', 'the first answer does not bring back its own level')
  await tick()
  assert.deepEqual(s.sends.map((x) => x.what), ['a=read', 'a=full'])
  s.sends[1].ok()
  await p2
  assert.equal(s.stored().a, 'full')
})

test('two failed clicks fall back to the stored level, not to the first click', async () => {
  const s = await loaded()
  const p1 = s.set('a', 'read')
  const p2 = s.set('a', 'full')
  await tick()
  s.sends[0].fail()
  await assert.rejects(p1, /refused/)
  assert.equal(s.shown().a, 'full', 'the second one is still on its way')
  await tick()
  s.sends[1].fail()
  await assert.rejects(p2, /refused/)
  assert.equal(s.shown().a, 'off')
})

test('a failure after a success falls back to what the success stored', async () => {
  const s = await loaded()
  const p1 = s.set('a', 'read')
  const p2 = s.set('a', 'full')
  await tick()
  s.sends[0].ok()
  await p1
  await tick()
  s.sends[1].fail()
  await assert.rejects(p2)
  assert.equal(s.shown().a, 'read')
})

test('a failed write for one row leaves another row\'s write alone', async () => {
  const s = await loaded()
  const p1 = s.set('a', 'read')
  const p2 = s.set('b', 'full')
  await tick()
  s.sends[0].fail()
  await assert.rejects(p1)
  assert.deepEqual(s.shown(), { a: 'off', b: 'full' })
  await tick()
  s.sends[1].ok()
  await p2
  assert.deepEqual(s.shown(), { a: 'off', b: 'full' })
})

test('a read that started before a write never brings the old level back', async () => {
  const s = await loaded()
  const old = s.res.load() // reads a=off
  const p = s.set('a', 'full')
  await tick()
  s.reads[1].ok()
  await old
  assert.equal(s.shown().a, 'full', 'dropped while the write is on its way')
  s.sends[0].ok()
  await p
  await tick()
  assert.equal(s.shown().a, 'full')
  assert.equal(s.reads.length, 3, 'read again once idle')
  s.reads[2].ok()
  await tick()
  assert.equal(s.shown().a, 'full')
})

test('a read that started before a write and lands after it is read again', async () => {
  const s = await loaded()
  const old = s.res.load()
  const p = s.set('a', 'full')
  await tick()
  s.sends[0].ok()
  await p
  s.reads[1].ok() // still says a=off
  await tick()
  assert.equal(s.shown().a, 'full')
  s.reads[2].ok()
  await old
  assert.equal(s.shown().a, 'full')
})

test('an older read landing after a newer one is dropped, its failure too', async () => {
  const s = setup()
  const first = s.res.load()
  const second = s.res.load()
  const third = s.res.load()
  s.reads[2].ok()
  await third
  const before = s.seen.length
  s.reads[0].ok()
  s.reads[1].fail()
  await first
  await second
  assert.equal(s.seen.length, before)
})

test('a refused write reads the backend again: it knows better', async () => {
  const s = await loaded()
  const p = s.set('a', 'full')
  await tick()
  s.sends[0].fail()
  await assert.rejects(p)
  assert.equal(s.reads.length, 2)
})

test('a failed read keeps what is shown and rejects', async () => {
  const s = await loaded({ a: 'read', b: 'off' })
  const p = s.res.load()
  s.reads[1].fail()
  await assert.rejects(p, /read/)
  assert.equal(s.shown().a, 'read')
})
