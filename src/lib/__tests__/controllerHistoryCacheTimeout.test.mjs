// The Controller's history cache must never hold up a session: every call
// answers within its timeout, whatever IndexedDB does (another tab holding the
// database while a delete is pending queues every open in every tab).
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { HistoryCache, hydrateOutcome, withTimeout } from '../../controller/historyCache.ts'

const T = 30
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

/** Resolves to `v` after `ms`, records whether anything awaited past the deadline. */
async function timed(p) {
  const t0 = Date.now()
  const v = await p
  return { v, ms: Date.now() - t0 }
}

test('withTimeout gives the value when it comes in time', async () => {
  assert.equal(await withTimeout(Promise.resolve(7), T, 0), 7)
})

test('withTimeout falls back when the work never settles', async () => {
  const { v, ms } = await timed(withTimeout(new Promise(() => {}), T, 'fallback'))
  assert.equal(v, 'fallback')
  assert.ok(ms < T + 200, `took ${ms}ms`)
})

test('withTimeout falls back on a rejection', async () => {
  assert.equal(await withTimeout(Promise.reject(new Error('x')), T, null), null)
})

test('withTimeout hands a late value to onLate (e.g. to close a connection)', async () => {
  const late = []
  const v = await withTimeout(sleep(T * 3).then(() => 'db'), T, null, (x) => late.push(x))
  assert.equal(v, null)
  await sleep(T * 4)
  assert.deepEqual(late, ['db'])
})

test('a catch-up cursor lands on the cache only when it is that exact window', () => {
  const cursor = { after: 4000, log_id: 'L' }
  assert.equal(hydrateOutcome({ end: 4000, logId: 'L' }, cursor), 'cache')
  // Unreadable / timed out / evicted by another tab.
  assert.equal(hydrateOutcome(null, cursor), 'refetch')
  // Another tab cached the run further along, or a different log.
  assert.equal(hydrateOutcome({ end: 5200, logId: 'L' }, cursor), 'refetch')
  assert.equal(hydrateOutcome({ end: 4000, logId: 'M' }, cursor), 'refetch')
})

// ── IndexedDB stubs ─────────────────────────────────────────────────────────

/** An IndexedDB whose requests never answer (a delete pending in another tab). */
function silentIdb(log = []) {
  return {
    open: () => (log.push('open'), {}),
    deleteDatabase: () => (log.push('delete'), {}),
  }
}

/** An IndexedDB whose delete reports `blocked` (another tab holds it open). */
function blockedDeleteIdb(log = []) {
  return {
    open: () => (log.push('open'), {}),
    deleteDatabase: () => {
      log.push('delete')
      const r = {}
      setTimeout(() => r.onblocked?.(), 1)
      return r
    },
  }
}

async function withIdb(idb, fn) {
  const prev = globalThis.indexedDB
  globalThis.indexedDB = idb
  try {
    await fn()
  } finally {
    if (prev === undefined) delete globalThis.indexedDB
    else globalThis.indexedDB = prev
  }
}

test('a cache that never answers: bindHost / ready / load / clear all resolve in time', async () => {
  await withIdb(silentIdb(), async () => {
    const cache = new HistoryCache(undefined, { timeoutMs: T })
    for (const call of [() => cache.bindHost('fp'), () => cache.ready(), () => cache.load('r1'), () => cache.clear()]) {
      const { ms } = await timed(call())
      assert.ok(ms < T * 3 + 200, `took ${ms}ms`)
    }
    // Never bound: nothing is offered from the cache, so open_run asks for a tail.
    assert.equal(cache.peek('r1'), null)
    assert.equal(await cache.load('r1'), null)
  })
})

test('an unbound cache neither reads nor queues writes', async () => {
  await withIdb(silentIdb(), async () => {
    const cache = new HistoryCache(undefined, { timeoutMs: T })
    cache.save('r1', { lines: ['a'], segments: [{ start: 0, count: 1 }], start: 0, end: 10, hasOlder: false, logId: 'L', preamble: null })
    assert.equal(cache.peek('r1'), null)
    assert.equal(await cache.load('r1'), null)
  })
})

test('clear() does not wait on a delete another tab is blocking', async () => {
  const log = []
  await withIdb(blockedDeleteIdb(log), async () => {
    const cache = new HistoryCache(undefined, { timeoutMs: 5_000 })
    const { ms } = await timed(cache.clear())
    assert.ok(ms < 1_000, `took ${ms}ms`)
    assert.deepEqual(log, ['delete'])
  })
})

test('an open that only succeeds after the deadline is closed, and a later call tries again', async () => {
  const log = []
  const idb = {
    open: () => {
      log.push('open')
      const r = { result: null }
      setTimeout(() => {
        r.result = {
          close: () => log.push('close'),
          transaction: () => {
            throw new Error('unused')
          },
        }
        r.onsuccess?.()
      }, T * 3)
      return r
    },
    deleteDatabase: () => ({}),
  }
  await withIdb(idb, async () => {
    const cache = new HistoryCache(undefined, { timeoutMs: T })
    await cache.bindHost('fp')
    await sleep(T * 4)
    // The late connection must not linger: it would block other tabs' deletes.
    assert.deepEqual(log, ['open', 'close'])
    await cache.bindHost('fp')
    assert.equal(log.filter((l) => l === 'open').length, 2)
  })
})
