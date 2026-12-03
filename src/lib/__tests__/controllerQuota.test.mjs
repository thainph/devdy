// Unit tests for lib/controllerQuota.ts (Remote Control quota pill / sheet).
// Run: node --test src/lib/__tests__/controllerQuota.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  accountAbbr,
  endedSwipe,
  ageParts,
  countdownParts,
  hasQuotaData,
  mostHeadroom,
  noteQuotaSamples,
  quotaAccounts,
  quotaPill,
  quotaRefreshStep,
  quotaStrip,
  sortByHeadroom,
  windowTone,
  worstTone,
} from '../controllerQuota.ts'

const NOW = Date.parse('2026-12-03T10:00:00Z')
const iso = (ms) => new Date(ms).toISOString()
const H = 3_600_000

function win(percent, extra = {}) {
  return {
    percent,
    is_warning: percent >= 80,
    is_over: percent >= 100,
    reset: iso(NOW + 2 * H),
    captured_at: iso(NOW - 3 * 60_000),
    is_stale: false,
    ...extra,
  }
}

function input(over = {}) {
  return {
    claudeAccounts: [
      { id: 'w', label: 'work', active: true, windows: { five_hour: win(78), week: win(52), plan: 'max' } },
      { id: 'p', label: 'personal', active: false, windows: { five_hour: win(23), week: win(31) } },
      {
        id: 's',
        label: 'sora',
        active: false,
        windows: { five_hour: win(100), week: win(88, { is_stale: true, captured_at: iso(NOW - 2 * H) }) },
      },
    ],
    claude: null,
    codex: null,
    codexWindows: { five_hour: win(12), week: win(44) },
    ...over,
  }
}

test('tones rank none < ok < warning < over', () => {
  assert.equal(windowTone(null), 'none')
  assert.equal(windowTone({ is_warning: true, is_over: false }), 'warning')
  assert.equal(windowTone({ is_warning: true, is_over: true }), 'over')
  assert.equal(worstTone(['ok', 'over', 'warning']), 'over')
  assert.equal(worstTone([]), 'none')
})

test('accounts carry both windows, staleness and headroom', () => {
  const list = quotaAccounts(input(), NOW)
  assert.deepEqual(list.map((a) => a.label), ['work', 'personal', 'sora', 'Codex'])
  const work = list[0]
  assert.equal(work.active, true)
  assert.equal(work.plan, 'max')
  assert.equal(work.five.percent, 78)
  assert.equal(work.week.percent, 52)
  assert.equal(work.headroom, 22)
  assert.equal(work.tone, 'ok')
  assert.equal(work.capturedAt, NOW - 3 * 60_000)
  const sora = list[2]
  assert.equal(sora.tone, 'over')
  assert.equal(sora.stale, true)
  assert.equal(sora.five.fill, 100)
  assert.equal(sora.headroom, 0)
  assert.equal(list[3].engine, 'codex')
})

test('an older Host: one window from the single verdict, labelled by the run account', () => {
  const list = quotaAccounts(
    {
      claudeAccounts: [],
      claude: { source: 'plan', period: '5h', percent: 40, is_warning: false, is_over: false, reset: iso(NOW + H), is_stale: true },
      claudeAccount: 'work',
      codex: { source: 'disabled', period: 'week', percent: 0, is_warning: false, is_over: false, is_stale: false },
    },
    NOW,
  )
  // Codex without data and not in use is left out.
  assert.deepEqual(list.map((a) => a.label), ['work'])
  assert.equal(list[0].five.percent, 40)
  assert.equal(list[0].week, null)
  assert.equal(list[0].stale, true)
})

test('a Codex run marks Codex as the account in use', () => {
  const list = quotaAccounts(input({ engine: 'codex' }), NOW)
  assert.deepEqual(list.filter((a) => a.active).map((a) => a.label), ['Codex'])
})

test('sorted by headroom, accounts without numbers last', () => {
  const base = input()
  base.claudeAccounts.push({ id: 'n', label: 'new', active: false, budget: null })
  const sorted = sortByHeadroom(quotaAccounts(base, NOW))
  assert.deepEqual(sorted.map((a) => a.label), ['personal', 'Codex', 'work', 'sora', 'new'])
  assert.equal(mostHeadroom(sorted).label, 'personal')
  // No choice to make with a single account.
  assert.equal(mostHeadroom(sorted.slice(0, 1)), null)
  assert.equal(hasQuotaData(sorted), true)
  assert.equal(hasQuotaData([]), false)
})

test('the pill: one bar per account, the in-use % and the worst border', () => {
  const pill = quotaPill(quotaAccounts(input(), NOW))
  assert.deepEqual(pill.bars.map((b) => [b.key, b.fill, b.tone]), [
    ['claude:w', 78, 'ok'],
    ['claude:p', 23, 'ok'],
    ['claude:s', 100, 'over'],
    ['codex', 12, 'ok'],
  ])
  assert.equal(pill.percent, 78)
  assert.equal(pill.label, 'work')
  assert.equal(pill.percentTone, 'ok')
  assert.equal(pill.border, 'over')
  const empty = quotaPill([])
  assert.equal(empty.percent, null)
  assert.equal(empty.border, 'none')
})

test('countdowns keep their two largest units', () => {
  assert.equal(countdownParts(null, NOW), null)
  assert.equal(countdownParts(NOW - 1, NOW), null)
  assert.deepEqual(countdownParts(NOW + 20_000, NOW), { m: 1 })
  assert.deepEqual(countdownParts(NOW + 38 * 60_000, NOW), { m: 38 })
  assert.deepEqual(countdownParts(NOW + 3 * H + 40 * 60_000, NOW), { h: 3, m: 40 })
  assert.deepEqual(countdownParts(NOW + 5 * 24 * H + 2 * H + 5 * 60_000, NOW), { d: 5, h: 2 })
})

test('ages are in one unit', () => {
  assert.equal(ageParts(null, NOW), null)
  assert.deepEqual(ageParts(NOW - 10_000, NOW), { unit: 'now', n: 0 })
  assert.deepEqual(ageParts(NOW - 3 * 60_000, NOW), { unit: 'm', n: 3 })
  assert.deepEqual(ageParts(NOW - 2 * H, NOW), { unit: 'h', n: 2 })
  assert.deepEqual(ageParts(NOW - 50 * H, NOW), { unit: 'd', n: 2 })
  // A clock behind the Host's is not "in the future".
  assert.deepEqual(ageParts(NOW + 60_000, NOW), { unit: 'now', n: 0 })
})

test('the 5-hour forecast uses the window pace and remembered samples', () => {
  // 78% two hours before the reset: 3 h in at 26%/h → runs out in ~50 min.
  const work = quotaAccounts(input(), NOW)[0]
  assert.equal(work.forecast.kind, 'exhaust')
  assert.ok(work.forecast.at > NOW && work.forecast.at < NOW + 2 * H)
  const samples = noteQuotaSamples({}, quotaAccounts(input(), NOW - 30 * 60_000), NOW - 30 * 60_000)
  assert.equal(samples['claude:w'].length, 1)
  // Same reading half an hour later: flat pace, safe.
  const flat = quotaAccounts(input(), NOW, samples)[0]
  assert.equal(flat.forecast.kind, 'safe')
})

test('a refresh ignores frames before its ack and ends on the first non-probing frame after', () => {
  let p = 'sent'
  p = quotaRefreshStep(p, { kind: 'frame', refreshing: false })
  assert.equal(p, 'sent', 'a post-turn push before the reply does not end it')
  p = quotaRefreshStep(p, { kind: 'ack', ok: true, refreshing: true })
  assert.equal(p, 'probing')
  p = quotaRefreshStep(p, { kind: 'frame', refreshing: true })
  assert.equal(p, 'probing', 'a frame sent while the Host still probes')
  p = quotaRefreshStep(p, { kind: 'frame', refreshing: false })
  assert.equal(p, 'idle')
})

test('a refresh the Host did not probe for, or refused, ends at the ack', () => {
  assert.equal(quotaRefreshStep('sent', { kind: 'ack', ok: true, refreshing: false }), 'idle')
  assert.equal(quotaRefreshStep('sent', { kind: 'ack', ok: false, refreshing: true }), 'idle')
  assert.equal(quotaRefreshStep('idle', { kind: 'frame', refreshing: false }), 'idle')
  assert.equal(quotaRefreshStep('idle', { kind: 'ack', ok: true, refreshing: true }), 'idle')
})

test('accountAbbr: two letters per account', () => {
  assert.equal(accountAbbr('work-acme'), 'WA')
  assert.equal(accountAbbr('personal'), 'PE')
  assert.equal(accountAbbr('ops'), 'OP')
  assert.equal(accountAbbr('Jane Doe'), 'JD')
  assert.equal(accountAbbr('me.work@example.com'), 'MW')
  assert.equal(accountAbbr('x'), 'X')
  assert.equal(accountAbbr(''), '?')
  assert.equal(accountAbbr('Codex', 'codex'), 'CX')
})

test('quotaStrip: one item per account with numbers, the one in use first', () => {
  const strip = quotaStrip(quotaAccounts(input({ engine: 'codex' }), NOW))
  assert.deepEqual(
    strip.map((i) => [i.abbr, i.percent, i.tone, i.active]),
    [
      ['CX', 12, 'ok', true],
      ['WO', 78, 'ok', false],
      ['PE', 23, 'ok', false],
      ['SO', 100, 'over', false],
    ],
  )
  // The 5-hour window, else the week.
  const weekOnly = input({ codexWindows: null, claudeAccounts: [{ id: 'w', label: 'w', active: true, windows: { week: win(40) } }] })
  assert.deepEqual(
    quotaStrip(quotaAccounts(weekOnly, NOW)).map((i) => i.percent),
    [40],
  )
})

test('endedSwipe: a sideways swipe or a scroll is not a tap', () => {
  assert.equal(endedSwipe(0, 0), false)
  assert.equal(endedSwipe(3, 0), false)
  assert.equal(endedSwipe(9, 0), false)
  assert.equal(endedSwipe(-12, 0), true)
  assert.equal(endedSwipe(2, 5), true)
  // iOS reports sub-pixel scroll offsets on a plain tap.
  assert.equal(endedSwipe(1, 0.5), false)
})
