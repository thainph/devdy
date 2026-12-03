// Unit tests for the phone's Slack list / thread logic (lib/remoteSlackThread.ts).
// Run: node --test src/lib/__tests__/remoteSlackThread.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  buildSlackThreadRows,
  filterSlackThreads,
  isOpenableSlackUrl,
  isWaitingOnYou,
  localYmdOf,
  relativeDay,
  slackFilterCounts,
  slackLastLine,
  slackMrkdwnContext,
  workspaceDomainOf,
} from '../remoteSlackThread.ts'
import { mrkdwnToHtml } from '../slackMrkdwnCore.ts'

function row(id, over = {}) {
  return {
    id,
    new_count: 0,
    project_id: null,
    updated_at: '2026-12-01T00:00:00Z',
    last_reply_at: null,
    last_by_me: null,
    ...over,
  }
}

/** A local time `day` days from 2026-12-03 at hh:mm, as ISO. */
function at(day, hh, mm = 0) {
  return new Date(2026, 11, 3 + day, hh, mm).toISOString()
}

function msg(ts, user, posted_at, over = {}) {
  return { ts, author_name: user ?? 'Bot', posted_at, user_id: user, is_bot: user === null, subtype: null, ...over }
}

test('filters: new, waiting on you, all — scoped and newest first', () => {
  const threads = [
    row('a', { new_count: 2, last_by_me: false, last_reply_at: '2026-12-02T00:00:00Z', project_id: 'p1' }),
    row('b', { last_by_me: true, last_reply_at: '2026-12-03T00:00:00Z', project_id: 'p1' }),
    row('c', { last_by_me: false, last_reply_at: '2026-12-04T00:00:00Z', project_id: 'p2' }),
    row('d', { new_count: 1, last_by_me: null }),
  ]
  assert.deepEqual(filterSlackThreads(threads, 'new', null).map((t) => t.id), ['a', 'd'])
  assert.deepEqual(filterSlackThreads(threads, 'waiting', null).map((t) => t.id), ['c', 'a'])
  assert.deepEqual(filterSlackThreads(threads, 'all', null).map((t) => t.id), ['c', 'b', 'a', 'd'])
  assert.deepEqual(filterSlackThreads(threads, 'all', 'p1').map((t) => t.id), ['b', 'a'])
  assert.deepEqual(slackFilterCounts(threads, null), { new: 2, waiting: 2, all: 4 })
  assert.deepEqual(slackFilterCounts(threads, 'p2'), { new: 0, waiting: 1, all: 1 })
})

test('unknown authorship is never "waiting on you"', () => {
  assert.equal(isWaitingOnYou({ last_by_me: null }), false)
  assert.equal(isWaitingOnYou({ last_by_me: true }), false)
  assert.equal(isWaitingOnYou({ last_by_me: false }), true)
})

test('last line names the author, "you" for your own, preview for an older Host', () => {
  const base = { preview: 'Root text', last_author: 'Alice', last_text: 'ok', last_by_me: false }
  assert.deepEqual(slackLastLine(base, 'You'), { author: 'Alice', text: 'ok' })
  assert.deepEqual(slackLastLine({ ...base, last_by_me: true }, 'You'), { author: 'You', text: 'ok' })
  assert.deepEqual(slackLastLine({ ...base, last_text: null, last_author: null }, 'You'), { author: null, text: 'Root text' })
})

test('rows: day separators, grouping within 5 minutes, new divider', () => {
  const messages = [
    msg('1', 'U1', at(-1, 17, 42)),
    msg('2', 'U1', at(-1, 17, 43)), // grouped
    msg('3', 'U1', at(-1, 17, 49)), // > 5 min: new header
    msg('4', 'U2', at(-1, 18, 5)),
    msg('5', 'U2', at(0, 9, 0)), // next day: separator breaks the group
    msg('6', null, at(0, 9, 12)),
    msg('7', null, at(0, 9, 13)), // new divider breaks the group
  ]
  const rows = buildSlackThreadRows(messages, 1)
  const shape = rows.map((r) => (r.kind === 'message' ? `${r.message.ts}${r.continued ? '+' : ''}` : r.kind))
  assert.deepEqual(shape, ['day', '1', '2+', '3', '4', 'day', '5', '6', 'new', '7'])
  assert.equal(rows[0].ymd, localYmdOf(at(-1, 17, 42)))
})

test('rows: every message new puts the divider first; a deleted message never groups', () => {
  const messages = [msg('1', 'U1', at(0, 9)), msg('2', 'U1', at(0, 9, 1), { subtype: 'tombstone' }), msg('3', 'U1', at(0, 9, 2))]
  const shape = buildSlackThreadRows(messages, 9).map((r) => (r.kind === 'message' ? `${r.message.ts}${r.continued ? '+' : ''}` : r.kind))
  assert.deepEqual(shape, ['day', 'new', '1', '2', '3'])
  assert.deepEqual(
    buildSlackThreadRows([], 3),
    [],
  )
})

test('relative day labels', () => {
  const now = new Date(2026, 11, 3, 10, 0)
  assert.equal(relativeDay(localYmdOf(at(0, 1)), now), 'today')
  assert.equal(relativeDay(localYmdOf(at(-1, 23)), now), 'yesterday')
  assert.equal(relativeDay(localYmdOf(at(-2, 12)), now), null)
})

test('mentions render as names through the mrkdwn context', () => {
  const ctx = slackMrkdwnContext({
    users: { U1: { name: 'Alice', real_name: 'Alice Example' } },
    channels: { C1: 'general' },
    thread_url: 'https://acme.slack.com/archives/C1/p1700000000000100',
  })
  assert.equal(ctx.workspaceDomain, 'acme.slack.com')
  const html = mrkdwnToHtml('Hi <@U1>, see <#C1> and *this*', ctx)
  assert.match(html, /@Alice/)
  assert.match(html, /#general/)
  assert.match(html, /<strong>this<\/strong>/)
  assert.doesNotMatch(html, /U1/)
})

test('workspace domain and openable urls', () => {
  assert.equal(workspaceDomainOf(null), null)
  assert.equal(workspaceDomainOf('https://evil.test/archives/C1/p1'), null)
  assert.equal(isOpenableSlackUrl('https://acme.slack.com/files/x'), true)
  assert.equal(isOpenableSlackUrl('javascript:alert(1)'), false)
  assert.equal(isOpenableSlackUrl(null), false)
})
