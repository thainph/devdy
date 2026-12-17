// Unit tests for src/lib/myPrs.ts helpers.
// Run: node --test src/lib/__tests__/myPrs.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  ciTone,
  countNew,
  groupMyPrs,
  hasNewResponse,
  hiddenDraftCount,
  markSeen,
  mergeSeen,
  myPrsBody,
  planMyPrFocus,
  reviewerKey,
  seenStorage,
  splitReviewers,
  emptySeen,
  sanitizeSeen,
  MY_PR_GROUPS,
} from '../myPrs.ts'

let seq = 0
function pr(extra = {}) {
  seq += 1
  return {
    key: `acme/web#${seq}`,
    owner: 'acme',
    repo: 'web',
    number: seq,
    title: `PR ${seq}`,
    html_url: `https://github.com/acme/web/pull/${seq}`,
    draft: false,
    created_at: null,
    updated_at: '2026-10-01T10:00:00Z',
    account_label: 'alice',
    project_name: null,
    group: 'waiting',
    review_decision: null,
    ci_state: null,
    conflict: false,
    reviewers: [],
    threads: [],
    unresolved_count: 0,
    bot_comment_count: 0,
    last_activity: null,
    ...extra,
  }
}

// --- ciTone ---

test('ciTone: SUCCESS → ok', () => assert.equal(ciTone('SUCCESS'), 'ok'))
test('ciTone: FAILURE → failed', () => assert.equal(ciTone('FAILURE'), 'failed'))
test('ciTone: ERROR → failed', () => assert.equal(ciTone('ERROR'), 'failed'))
test('ciTone: PENDING → running', () => assert.equal(ciTone('PENDING'), 'running'))
test('ciTone: EXPECTED → running', () => assert.equal(ciTone('EXPECTED'), 'running'))
test('ciTone: null → null', () => assert.equal(ciTone(null), null))
test('ciTone: unknown string → null', () => assert.equal(ciTone('WHATEVER'), null))

// --- groupMyPrs ---

test('groupMyPrs: returns groups in display order', () => {
  const items = [
    pr({ group: 'waiting' }),
    pr({ group: 'action' }),
    pr({ group: 'ready' }),
    pr({ group: 'draft' }),
  ]
  const out = groupMyPrs(items)
  assert.deepEqual(out.map(g => g.group), ['action', 'ready', 'waiting', 'draft'])
})

test('groupMyPrs: empty groups are omitted', () => {
  const items = [pr({ group: 'ready' }), pr({ group: 'ready' })]
  const out = groupMyPrs(items)
  assert.equal(out.length, 1)
  assert.equal(out[0].group, 'ready')
})

test('groupMyPrs: showDrafts=false hides draft group', () => {
  const items = [pr({ group: 'draft' }), pr({ group: 'waiting' })]
  const out = groupMyPrs(items, { showDrafts: false })
  assert.equal(out.length, 1)
  assert.equal(out[0].group, 'waiting')
})

test('groupMyPrs: showDrafts=true shows draft group', () => {
  const items = [pr({ group: 'draft' }), pr({ group: 'waiting' })]
  const out = groupMyPrs(items, { showDrafts: true })
  assert.equal(out.length, 2)
})

test('groupMyPrs: query filters by title', () => {
  const items = [pr({ group: 'waiting', title: 'Fix auth bug' }), pr({ group: 'waiting', title: 'Add CSV export' })]
  const out = groupMyPrs(items, { query: 'auth' })
  assert.equal(out[0].items.length, 1)
  assert.equal(out[0].items[0].title, 'Fix auth bug')
})

test('groupMyPrs: query matches repo', () => {
  const items = [
    pr({ group: 'waiting', repo: 'api', title: 'X' }),
    pr({ group: 'waiting', repo: 'web', title: 'Y' }),
  ]
  const out = groupMyPrs(items, { query: 'api' })
  assert.equal(out[0].items.length, 1)
  assert.equal(out[0].items[0].repo, 'api')
})

test('groupMyPrs: query matches reviewer login', () => {
  const items = [
    pr({ group: 'waiting', reviewers: [{ login: 'alice', kind: 'user', avatar_url: null, is_bot: false, state: 'pending', submitted_at: null }] }),
    pr({ group: 'waiting', reviewers: [{ login: 'bob', kind: 'user', avatar_url: null, is_bot: false, state: 'approved', submitted_at: null }] }),
  ]
  const out = groupMyPrs(items, { query: 'alice' })
  assert.equal(out[0].items.length, 1)
})

test('groupMyPrs: empty query returns all', () => {
  const items = [pr({ group: 'action' }), pr({ group: 'waiting' }), pr({ group: 'ready' })]
  const out = groupMyPrs(items, { query: '' })
  assert.equal(out.reduce((s, g) => s + g.items.length, 0), 3)
})

// --- seen helpers ---

test('emptySeen: has since and empty keys', () => {
  const now = '2026-10-01T00:00:00Z'
  const s = emptySeen(now)
  assert.equal(s.since, now)
  assert.deepEqual(s.keys, {})
})

test('sanitizeSeen: null input → fresh seen', () => {
  const s = sanitizeSeen(null, '2026-10-01T00:00:00Z')
  assert.deepEqual(s.keys, {})
})

test('sanitizeSeen: corrupt keys are dropped', () => {
  const s = sanitizeSeen({ since: '2026-10-01T00:00:00Z', keys: { 'a/b#1': 'not-a-date', 'a/b#2': '2026-10-02T00:00:00Z' } }, '2026-01-01T00:00:00Z')
  assert.equal('a/b#1' in s.keys, false)
  assert.equal('a/b#2' in s.keys, true)
})

test('sanitizeSeen: invalid since → fresh', () => {
  const s = sanitizeSeen({ since: 'nope', keys: {} }, '2026-10-01T00:00:00Z')
  assert.equal(s.since, '2026-10-01T00:00:00Z')
})

// --- hasNewResponse ---

test('hasNewResponse: no last_activity → false', () => {
  const item = pr({ last_activity: null })
  const seen = emptySeen('2026-10-01T00:00:00Z')
  assert.equal(hasNewResponse(item, seen), false)
})

test('hasNewResponse: activity after since → true', () => {
  const item = pr({ last_activity: { author: 'bob', kind: 'commented', body: 'hi', at: '2026-10-02T00:00:00Z' } })
  const seen = emptySeen('2026-10-01T00:00:00Z')
  assert.equal(hasNewResponse(item, seen), true)
})

test('hasNewResponse: activity before since → false', () => {
  const item = pr({ last_activity: { author: 'bob', kind: 'commented', body: 'hi', at: '2025-01-01T00:00:00Z' } })
  const seen = emptySeen('2026-10-01T00:00:00Z')
  assert.equal(hasNewResponse(item, seen), false)
})

test('hasNewResponse: activity before seen key → false', () => {
  const item = pr({
    key: 'acme/web#1',
    last_activity: { author: 'bob', kind: 'commented', body: 'hi', at: '2026-10-01T12:00:00Z' },
  })
  const seen = { since: '2026-01-01T00:00:00Z', keys: { 'acme/web#1': '2026-10-01T13:00:00Z' } }
  assert.equal(hasNewResponse(item, seen), false)
})

test('hasNewResponse: activity after seen key → true', () => {
  const item = pr({
    key: 'acme/web#1',
    last_activity: { author: 'bob', kind: 'commented', body: 'hi', at: '2026-10-01T14:00:00Z' },
  })
  const seen = { since: '2026-01-01T00:00:00Z', keys: { 'acme/web#1': '2026-10-01T13:00:00Z' } }
  assert.equal(hasNewResponse(item, seen), true)
})

// --- markSeen ---

test('markSeen: sets key to last_activity.at', () => {
  const item = pr({ key: 'acme/web#1', last_activity: { author: 'bob', kind: 'commented', body: '', at: '2026-10-02T00:00:00Z' } })
  const seen = emptySeen('2026-10-01T00:00:00Z')
  const updated = markSeen(seen, item, [item])
  assert.equal(updated.keys['acme/web#1'], '2026-10-02T00:00:00Z')
})

test('markSeen: removes keys for items no longer listed', () => {
  const item1 = pr({ key: 'acme/web#1', last_activity: { author: 'bob', kind: 'commented', body: '', at: '2026-10-02T00:00:00Z' } })
  const seen = { since: '2026-01-01T00:00:00Z', keys: { 'acme/web#2': '2026-10-01T00:00:00Z' } }
  // #2 is no longer listed
  const updated = markSeen(seen, item1, [item1])
  assert.equal('acme/web#2' in updated.keys, false)
})

test('markSeen: no last_activity → key not set', () => {
  const item = pr({ key: 'acme/web#5', last_activity: null })
  const seen = emptySeen('2026-10-01T00:00:00Z')
  const updated = markSeen(seen, item, [item])
  assert.equal('acme/web#5' in updated.keys, false)
})

// --- MY_PR_GROUPS order ---

test('MY_PR_GROUPS has correct order', () => {
  assert.deepEqual([...MY_PR_GROUPS], ['action', 'ready', 'waiting', 'draft'])
})

test('markSeen: without the full list nothing is dropped', () => {
  const item = pr({ last_activity: activity('2026-10-02T00:00:00Z') })
  const seen = { since: '2026-01-01T00:00:00Z', keys: { 'acme/web#gone': '2026-10-01T00:00:00Z' } }
  assert.deepEqual(Object.keys(markSeen(seen, item).keys).sort(), ['acme/web#gone', item.key].sort())
})

test('markSeen: never moves a mark back', () => {
  const item = pr({ last_activity: activity('2026-10-02T00:00:00Z') })
  const seen = { since: '2026-01-01T00:00:00Z', keys: { [item.key]: '2026-10-03T00:00:00Z' } }
  assert.equal(markSeen(seen, item, [item]).keys[item.key], '2026-10-03T00:00:00Z')
})

// --- mergeSeen / seenStorage ---

function activity(at) {
  return { author: 'bob', kind: 'commented', body: '', at }
}

function memoryStorage(initial = {}) {
  const data = { ...initial }
  return { data, getItem: k => data[k] ?? null, setItem: (k, v) => { data[k] = v } }
}

test('mergeSeen: earliest since, latest mark per key, compared as times', () => {
  const a = { since: '2026-10-02T00:00:00Z', keys: { x: '2026-10-05T00:00:00Z', y: '2026-10-01T00:00:00Z' } }
  // 23:30-02:00 is 01:30Z the next day: later, although it sorts lower as text.
  const b = { since: '2026-10-01T00:00:00Z', keys: { x: '2026-10-04T00:00:00Z', y: '2026-09-30T23:30:00-02:00', z: '2026-10-03T00:00:00Z' } }
  const want = { since: b.since, keys: { x: a.keys.x, y: b.keys.y, z: b.keys.z } }
  assert.deepEqual(mergeSeen(a, b), want)
  assert.deepEqual(mergeSeen(b, a), want)
})

test('seenStorage: since is saved on the first load and kept by the next', () => {
  const storage = memoryStorage()
  seenStorage('k', () => storage).load('2026-10-01T00:00:00Z')
  const reopened = seenStorage('k', () => storage).load('2026-10-09T00:00:00Z')
  assert.equal(reopened.since, '2026-10-01T00:00:00Z')
  assert.equal(hasNewResponse(pr({ last_activity: activity('2026-10-05T00:00:00Z') }), reopened), true)
})

test('seenStorage: two windows do not overwrite each other', () => {
  const storage = memoryStorage()
  const one = seenStorage('k', () => storage)
  const two = seenStorage('k', () => storage)
  const items = [pr({ last_activity: activity('2026-10-02T00:00:00Z') }), pr({ last_activity: activity('2026-10-03T00:00:00Z') })]
  const seenOne = one.load('2026-10-01T00:00:00Z')
  const seenTwo = two.load('2026-10-01T00:00:00Z')
  one.update(seenOne, s => markSeen(s, items[0], items))
  two.update(seenTwo, s => markSeen(s, items[1], items))
  assert.deepEqual(Object.keys(JSON.parse(storage.data.k).keys).sort(), items.map(i => i.key).sort())
})

test('seenStorage: works when storage is unavailable or corrupt', () => {
  const broken = seenStorage('k', () => { throw new Error('denied') })
  const seen = broken.load('2026-10-01T00:00:00Z')
  const item = pr({ last_activity: activity('2026-10-02T00:00:00Z') })
  assert.equal(broken.update(seen, s => markSeen(s, item)).keys[item.key], '2026-10-02T00:00:00Z')
  assert.deepEqual(seenStorage('k', () => memoryStorage({ k: '{oops' })).load('2026-10-01T00:00:00Z'), emptySeen('2026-10-01T00:00:00Z'))
})

// --- reviewers ---

function reviewer(login, extra = {}) {
  return { login, kind: 'user', avatar_url: null, is_bot: false, state: 'pending', submitted_at: null, ...extra }
}

test('splitReviewers: caps the avatars and counts the rest', () => {
  const all = ['a', 'b', 'c'].map(l => reviewer(l))
  assert.deepEqual(splitReviewers(all, 3), { shown: all, more: 0 })
  assert.deepEqual(splitReviewers(all, 2), { shown: all.slice(0, 2), more: 1 })
})

test('reviewerKey: unique for a same-named team and repeated logins', () => {
  const all = [reviewer('core'), reviewer('core', { kind: 'team' }), reviewer('core')]
  assert.equal(new Set(all.map(reviewerKey)).size, 3)
})

// --- what the tab shows ---

test('myPrsBody: a failed account or refresh never hides a known list', () => {
  assert.equal(myPrsBody({ itemCount: 2, loaded: true, loading: false, failed: true }), 'list')
  assert.equal(myPrsBody({ itemCount: 2, loaded: false, loading: true, failed: false }), 'list')
})

test('myPrsBody: without PRs a failure is an error, not "no PRs"', () => {
  assert.equal(myPrsBody({ itemCount: 0, loaded: true, loading: false, failed: true }), 'error')
  assert.equal(myPrsBody({ itemCount: 0, loaded: true, loading: false, failed: false }), 'empty')
  assert.equal(myPrsBody({ itemCount: 0, loaded: false, loading: false, failed: false }), 'loading')
  assert.equal(myPrsBody({ itemCount: 0, loaded: true, loading: true, failed: true }), 'loading')
})

test('countNew: hidden drafts do not light the tab dot', () => {
  const seen = emptySeen('2026-10-01T00:00:00Z')
  const items = [pr({ group: 'draft', last_activity: activity('2026-10-02T00:00:00Z') }), pr()]
  assert.equal(countNew(items, seen, false), 0)
  assert.equal(countNew(items, seen, true), 1)
})

test('hiddenDraftCount: only drafts that match the search and are hidden', () => {
  const items = [pr({ group: 'draft', title: 'Chart' }), pr({ group: 'draft', title: 'Other' }), pr({ title: 'Chart too' })]
  assert.equal(hiddenDraftCount(items, 'chart', false), 1)
  assert.equal(hiddenDraftCount(items, '', false), 2)
  assert.equal(hiddenDraftCount(items, 'chart', true), 0)
  assert.equal(hiddenDraftCount(items, 'nothing', false), 0)
})

test('planMyPrFocus: waits for the first load even when a cached list has the PR', () => {
  const item = pr()
  assert.deepEqual(planMyPrFocus(item.key, { items: [item], loaded: false, onScreen: true, showDrafts: true }), { step: 'wait' })
  assert.deepEqual(planMyPrFocus(item.key, { items: [], loaded: false, onScreen: true, showDrafts: true }), { step: 'wait' })
})

test('planMyPrFocus: waits while the view is hidden, even for a PR that is gone', () => {
  const item = pr()
  const s = { items: [item], loaded: true, onScreen: false, showDrafts: true }
  assert.deepEqual(planMyPrFocus(item.key, s), { step: 'wait' })
  assert.deepEqual(planMyPrFocus('acme/web#gone', s), { step: 'wait' })
})

test('planMyPrFocus: opens the PR, revealing drafts only when needed', () => {
  const ready = pr({ group: 'ready' })
  const draft = pr({ group: 'draft' })
  const s = { items: [ready, draft], loaded: true, onScreen: true, showDrafts: false }
  assert.deepEqual(planMyPrFocus(ready.key, s), { step: 'open', revealDrafts: false })
  assert.deepEqual(planMyPrFocus(draft.key, s), { step: 'open', revealDrafts: true })
  assert.deepEqual(planMyPrFocus(draft.key, { ...s, showDrafts: true }), { step: 'open', revealDrafts: false })
})

test('planMyPrFocus: a PR no longer listed is reported', () => {
  assert.deepEqual(planMyPrFocus('acme/web#gone', { items: [pr()], loaded: true, onScreen: true, showDrafts: true }), { step: 'missing' })
})
