// Unit tests for lib/remoteDesktop/inboxParity.ts (the web PR Inbox /
// GitHub Mentions panes: card menus, header count, todo ref, view prefs).
// Run: node --test src/lib/__tests__/remoteInboxParity.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  bulkNextStep,
  isConnectionFailure,
  mentionMenuModel,
  mentionRef,
  prHeaderCount,
  prMenuModel,
  readMentionPrefs,
  readPrPrefs,
} from '../remoteDesktop/inboxParity.ts'
import {
  mentionMarkReadCmd,
  mentionMuteCmd,
  mentionSetCategoryCmd,
  mentionUnmuteCmd,
  parseStreamPayload,
} from '../../controller/protocol.ts'
import { createMentionsStore } from '../../controller/mentionsStore.ts'
import { createPrStore } from '../../controller/prStore.ts'

function pr(over = {}) {
  return {
    key: 'acme/web#42',
    account_id: 'work',
    account_label: 'work',
    owner: 'Acme',
    repo: 'web',
    number: 42,
    title: 'Fix login',
    html_url: 'https://github.com/Acme/web/pull/42',
    author_login: 'Octo',
    author_avatar_url: null,
    author_is_bot: false,
    draft: false,
    labels: [],
    updated_at: '2026-11-10T00:00:00Z',
    mapped: true,
    project_id: 'p1',
    repo_id: 'p1',
    project_name: 'Web',
    existing_run_id: null,
    existing_run_status: null,
    reviewer_accounts: [],
    requested_reviewers: [],
    updated_since_review: false,
    ...over,
  }
}

function mention(over = {}) {
  return {
    key: 'acc:1',
    thread_id: '1',
    account_id: 'acc',
    account_label: 'work',
    account_login: 'me',
    reason: 'mention',
    unread: false,
    kind: 'PullRequest',
    owner: 'acme',
    repo: 'web',
    number: 7,
    title: 'Refactor auth',
    html_url: 'https://github.com/acme/web/pull/7',
    updated_at: '2026-11-10T00:00:00Z',
    trigger: null,
    newer_comments: 0,
    answered: false,
    answered_at: null,
    project_id: 'p1',
    repo_id: 'p1',
    project_name: 'Web',
    existing_run_id: null,
    existing_run_status: null,
    state: 'open',
    reacted: false,
    user_is_author: false,
    audience: 1,
    cc: false,
    later: [],
    checked_at: '2026-11-10T00:00:00Z',
    category: 'reply',
    category_source: 'auto',
    category_reason: null,
    summary: null,
    triage_pending: false,
    ...over,
  }
}

const base = { runStatus: null, reviewing: false, botLogins: [] }

test('prMenuModel: no linked review → no "Review again"', () => {
  assert.equal(prMenuModel(pr(), base).reReview, 'hidden')
})

test('prMenuModel: a finished linked review can be reviewed again', () => {
  const item = pr({ existing_run_id: 'r1', existing_run_status: 'done' })
  assert.equal(prMenuModel(item, { ...base, runStatus: 'done' }).reReview, 'enabled')
})

test('prMenuModel: "Review again" is disabled while the review runs or starts', () => {
  const item = pr({ existing_run_id: 'r1' })
  assert.equal(prMenuModel(item, { ...base, runStatus: 'running' }).reReview, 'disabled')
  assert.equal(prMenuModel(item, { ...base, runStatus: 'fetched' }).reReview, 'disabled')
  assert.equal(prMenuModel(item, { ...base, runStatus: 'done', reviewing: true }).reReview, 'disabled')
})

test('prMenuModel: an unmapped PR offers "Add to devdy", never "Review again"', () => {
  const item = pr({ mapped: false, project_id: null, repo_id: null, existing_run_id: 'r1' })
  const m = prMenuModel(item, { ...base, runStatus: 'done' })
  assert.equal(m.addToDevdy, true)
  assert.equal(m.reReview, 'hidden')
  assert.equal(prMenuModel(pr(), base).addToDevdy, false)
})

test('prMenuModel: bot row — mark, undo a marked login (any case), or GitHub\'s own flag', () => {
  assert.equal(prMenuModel(pr(), base).bot, 'mark')
  assert.equal(prMenuModel(pr(), { ...base, botLogins: ['octo'] }).bot, 'unmark')
  assert.equal(prMenuModel(pr({ author_is_bot: true }), base).bot, 'detected')
  // A login the user marked can be undone even when GitHub flags it too.
  assert.equal(prMenuModel(pr({ author_is_bot: true }), { ...base, botLogins: ['octo'] }).bot, 'unmark')
})

test('prHeaderCount: the total, or visible / total while some are hidden', () => {
  assert.deepEqual(prHeaderCount(0, 0), { count: null, partial: false })
  assert.deepEqual(prHeaderCount(5, 5), { count: 5, partial: false })
  assert.deepEqual(prHeaderCount(3, 5), { count: '3 / 5', partial: true })
})

const actions = { hostActions: true, canTodo: true }

test('mentionMenuModel: moves to the other tabs; auto-sort only after a manual move', () => {
  const m = mentionMenuModel(mention(), actions)
  assert.deepEqual(m.moves, ['fyi', 'done'])
  assert.equal(m.autoSort, false)
  assert.equal(mentionMenuModel(mention({ category: 'fyi', category_source: 'user' }), actions).autoSort, true)
  assert.deepEqual(mentionMenuModel(mention({ category: 'fyi', category_source: 'user' }), actions).moves, ['reply', 'done'])
})

test('mentionMenuModel: an answered mention stays in Done (no moves)', () => {
  const m = mentionMenuModel(mention({ answered: true, category_source: 'user' }), actions)
  assert.deepEqual(m.moves, [])
  assert.equal(m.autoSort, false)
})

test('mentionMenuModel: mark read only while unread; todo not for Done', () => {
  assert.equal(mentionMenuModel(mention(), actions).markRead, false)
  assert.equal(mentionMenuModel(mention({ unread: true }), actions).markRead, true)
  assert.equal(mentionMenuModel(mention(), actions).addTodo, true)
  assert.equal(mentionMenuModel(mention({ answered: true, category: 'done' }), actions).addTodo, false)
  assert.equal(mentionMenuModel(mention(), { ...actions, canTodo: false }).addTodo, false)
})

test('mentionMenuModel: an older Host hides mark read, moves and mute', () => {
  const m = mentionMenuModel(mention({ unread: true }), { hostActions: false, canTodo: true })
  assert.equal(m.markRead, false)
  assert.deepEqual(m.moves, [])
  assert.equal(m.autoSort, false)
  assert.equal(m.mute, false)
  assert.equal(mentionMenuModel(mention(), actions).mute, true)
})

test('mentionRef: number, Discussion or bare repo', () => {
  assert.equal(mentionRef({ owner: 'acme', repo: 'web', kind: 'PullRequest', number: 7 }), 'acme/web#7')
  assert.equal(mentionRef({ owner: 'acme', repo: 'web', kind: 'Discussion', number: 3 }), 'acme/web · Discussion')
  assert.equal(mentionRef({ owner: 'acme', repo: 'web', kind: 'Issue', number: null }), 'acme/web')
})

test('readPrPrefs: the desktop defaults for nothing / garbage', () => {
  for (const raw of [undefined, null, 'x', 3, [], { groupBy: 'size', density: 'tiny', hideBots: 'no' }]) {
    const p = readPrPrefs(raw)
    assert.equal(p.groupBy, 'project')
    assert.equal(p.density, 'comfortable')
    assert.equal(p.hideBots, true)
    assert.equal(p.hideReviewedElsewhere, true)
    assert.deepEqual(p.botLogins, [])
    assert.deepEqual(p.collapsed, {})
    assert.deepEqual(p.filters, { projects: [], authors: [], accounts: [], statuses: [] })
  }
})

test('readPrPrefs: keeps valid choices, drops the rest', () => {
  const p = readPrPrefs({
    groupBy: 'author',
    density: 'compact',
    hideBots: false,
    hideReviewedElsewhere: false,
    botLogins: [' Renovate ', 'renovate', 7, ''],
    collapsed: { a: true, b: 'yes', c: false },
    filters: { authors: ['octo', 3], statuses: ['running'] },
  })
  assert.equal(p.groupBy, 'author')
  assert.equal(p.density, 'compact')
  assert.equal(p.hideBots, false)
  assert.equal(p.hideReviewedElsewhere, false)
  assert.deepEqual(p.botLogins, ['renovate'])
  assert.deepEqual(p.collapsed, { a: true, c: false })
  assert.deepEqual(p.filters.authors, ['octo'])
  assert.deepEqual(p.filters.statuses, ['running'])
})

test('readMentionPrefs: defaults, then valid choices', () => {
  assert.deepEqual(readMentionPrefs(undefined), {
    groupBy: 'project',
    tab: 'reply',
    filters: { reasons: [], accounts: [], repos: [] },
  })
  const p = readMentionPrefs({ groupBy: 'person', tab: 'done', filters: { repos: ['acme/web'] } })
  assert.equal(p.groupBy, 'person')
  assert.equal(p.tab, 'done')
  assert.deepEqual(p.filters.repos, ['acme/web'])
  assert.equal(readMentionPrefs({ groupBy: 'size', tab: 'later' }).tab, 'reply')
})

// ── Wire: the mention actions and the reviewed-elsewhere list ────────────────

const wirePr = (number, extra = {}) => ({
  key: `acme/web#${number}`, owner: 'Acme', repo: 'web', number, title: 't', html_url: 'https://github.com/x',
  author_login: 'octo', author_is_bot: false, draft: false, labels: [], updated_at: '2026-11-10T00:00:00Z',
  mapped: true, account_label: 'work', updated_since_review: false, ...extra,
})

test('pr_inbox: reviewed_elsewhere parses apart from items; absent from an older Host', () => {
  const p = parseStreamPayload({
    kind: 'pr_inbox',
    items: [wirePr(1)],
    reviewed_elsewhere: [wirePr(2, { reviewed_elsewhere_by: 'personal' }), { junk: true }],
    refreshing: false,
  })
  assert.deepEqual(p.items.map(i => i.number), [1])
  assert.deepEqual(p.reviewed_elsewhere.map(i => i.number), [2])
  assert.equal(p.reviewed_elsewhere[0].reviewed_elsewhere_by, 'personal')
  const old = parseStreamPayload({ kind: 'pr_inbox', items: [wirePr(1)], refreshing: false })
  assert.deepEqual(old.reviewed_elsewhere, [])
})

test('mention_mutes: well-formed entries only', () => {
  const p = parseStreamPayload({
    kind: 'mention_mutes',
    mutes: [
      { scope: 'repo', target: 'acme/web', label: 'acme/web', muted_at: '2026-12-01T00:00:00Z' },
      { scope: 'org', target: 'acme', label: 'acme' },
      { scope: 'thread', target: 7, label: 'x' },
    ],
  })
  assert.deepEqual(p.mutes, [{ scope: 'repo', target: 'acme/web', label: 'acme/web', muted_at: '2026-12-01T00:00:00Z' }])
  assert.equal(parseStreamPayload({ kind: 'mention_mutes' }), null)
})

test('mention command builders name the mention by key only', () => {
  assert.deepEqual(mentionMarkReadCmd('acc:1'), { kind: 'cmd', action: 'mention_mark_read', item_id: 'acc:1' })
  assert.deepEqual(mentionSetCategoryCmd('acc:1', 'fyi'), { kind: 'cmd', action: 'mention_set_category', item_id: 'acc:1', category: 'fyi' })
  assert.equal(mentionSetCategoryCmd('acc:1', null).category, 'auto')
  assert.deepEqual(mentionMuteCmd('acc:1', 'repo'), { kind: 'cmd', action: 'mention_mute', item_id: 'acc:1', scope: 'repo' })
  assert.deepEqual(mentionUnmuteCmd('repo', 'acme/web'), { kind: 'cmd', action: 'mention_unmute', item_id: 'acme/web', scope: 'repo' })
})

// ── "AI review all": stop on close / a dropped link ──────────────────────────

test('isConnectionFailure: only codes that mean the link is down', () => {
  for (const c of ['not_connected', 'connection_lost', 'disconnected']) assert.equal(isConnectionFailure(c), true, c)
  for (const c of ['busy', 'not_mapped', 'rate_limited', 'failed', null, undefined, '']) assert.equal(isConnectionFailure(c), false, String(c))
})

test('bulkNextStep: continue, cancelled on unmount, disconnected once the link is down', () => {
  const ok = { cancelled: false, connected: true, lastFailure: null }
  assert.equal(bulkNextStep(ok), 'continue')
  assert.equal(bulkNextStep({ ...ok, lastFailure: 'busy' }), 'continue', 'one refused PR does not stop the batch')
  assert.equal(bulkNextStep({ ...ok, cancelled: true }), 'cancelled')
  assert.equal(bulkNextStep({ ...ok, cancelled: true, connected: false }), 'cancelled', 'a closed pane stays quiet')
  assert.equal(bulkNextStep({ ...ok, connected: false }), 'disconnected')
  assert.equal(bulkNextStep({ ...ok, lastFailure: 'connection_lost' }), 'disconnected')
  assert.equal(bulkNextStep({ ...ok, lastFailure: 'not_connected' }), 'disconnected')
})

test('prStore keeps the raw refusal code of the last review, cleared on success', async () => {
  let ack = null
  const store = createPrStore((_cmd, onAck) => { ack = onAck; return true }, (r) => `msg:${r}`)
  const refused = store.review('acme/web#1')
  ack(false, 'connection_lost')
  assert.equal(await refused, null)
  assert.equal(store.state.lastCode, 'connection_lost')
  const accepted = store.review('acme/web#2')
  ack(true, null, 'run-1')
  assert.equal(await accepted, 'run-1')
  assert.equal(store.state.lastCode, null)
  const offline = createPrStore(() => false, (r) => `msg:${r}`)
  assert.equal(await offline.review('acme/web#3'), null)
  assert.equal(offline.state.lastCode, 'not_connected')
})

// ── Mention menu while a Check with AI start is in flight ────────────────────

test('mentionsStore: a menu write on a busy mention says why (in_flight), sends nothing', async () => {
  const sentCmds = []
  const acks = []
  const store = createMentionsStore((cmd, onAck) => { sentCmds.push(cmd.action); acks.push(onAck); return true }, (r) => `msg:${r}`)
  const check = store.checkStart('acc:1')
  assert.equal(store.state.busy['acc:1'], true)
  assert.equal(await store.markRead('acc:1'), false)
  assert.equal(store.state.error, 'msg:in_flight')
  assert.deepEqual(sentCmds, ['mention_check_start'], 'the mark read was not sent')
  acks[0](true, null, 'run-9')
  assert.equal(await check, 'run-9')
  const read = store.markRead('acc:1')
  acks[1](true, null)
  assert.equal(await read, true)
  assert.equal(store.state.error, null)
})
