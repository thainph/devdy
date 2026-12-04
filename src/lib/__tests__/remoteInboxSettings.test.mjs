// Unit tests for the web PR Inbox / GitHub Mentions panes' Host settings and
// desktop-parity helpers (lib/remoteDesktop/inboxParity.ts: accounts, badge,
// error codes), the wire frames that carry them (controller/protocol.ts) and
// the stores' settings actions (controller/prStore.ts, mentionsStore.ts).
// Run: node --test src/lib/__tests__/remoteInboxSettings.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  accountErrorKey,
  configuredAccounts,
  fetchErrorKey,
  mentionAccountTone,
  prBadgeCount,
} from '../remoteDesktop/inboxParity.ts'
import { effectiveAccountCount, makeAccountTone } from '../prInboxFilters.ts'
import {
  mentionPromptSetCmd,
  mentionsSetAiTriageCmd,
  mentionsSetLookbackCmd,
  parseStreamPayload,
  prInboxSetPollCmd,
  prPromptGetCmd,
  prPromptSetCmd,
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
    author_login: 'octo',
    author_avatar_url: null,
    author_is_bot: false,
    draft: false,
    labels: [],
    updated_at: '2026-11-16T00:00:00Z',
    mapped: true,
    project_id: 'p1',
    repo_id: 'p1',
    project_name: 'Web',
    existing_run_id: null,
    existing_run_status: null,
    reviewer_accounts: [{ account_id: 'work', account_label: 'work' }],
    requested_reviewers: [],
    updated_since_review: false,
    reviewers_known: true,
    ...over,
  }
}

// ── Accounts ─────────────────────────────────────────────────────────────────

test('configuredAccounts: the Host order and usability feed the desktop account helpers', () => {
  const accounts = configuredAccounts([
    { label: 'work', usable: true },
    { label: 'personal', usable: true },
    { label: 'broken', usable: false },
  ])
  // Two accounts can fetch → the chip shows, whatever the inbox holds.
  assert.equal(effectiveAccountCount(accounts, [pr()]), 2)
  // One usable account → no chip, even with two labels in the inbox.
  assert.equal(effectiveAccountCount(configuredAccounts([{ label: 'work', usable: true }]), [pr(), pr({ account_id: 'x' })]), 1)
  // Nothing configured (older Host) → the inbox's own accounts.
  assert.equal(effectiveAccountCount(configuredAccounts([]), [pr(), pr({ reviewer_accounts: [{ account_id: 'x', account_label: 'x' }] })]), 2)
  // Colours by place in the list, like the desktop (oldest first).
  const tone = makeAccountTone(accounts)
  const desktop = makeAccountTone([
    { id: 'a', created_at: '2026-01-01' },
    { id: 'b', created_at: '2026-02-01' },
  ])
  assert.equal(tone('work'), desktop('a'))
  assert.equal(tone('personal'), desktop('b'))
})

test('mentionAccountTone: a card named by account id gets its label\'s colour', () => {
  const wire = [{ label: 'work', usable: true }, { label: 'personal', usable: true }]
  const tone = mentionAccountTone(wire, [
    { account_id: 'acc-1', account_label: 'work' },
    { account_id: 'acc-2', account_label: 'personal' },
  ])
  const byLabel = makeAccountTone(configuredAccounts(wire))
  assert.equal(tone('acc-1'), byLabel('work'))
  assert.equal(tone('acc-2'), byLabel('personal'))
  assert.notEqual(tone('acc-1'), tone('acc-2'))
})

// ── Sidebar badge ────────────────────────────────────────────────────────────

test('prBadgeCount follows the desktop store\'s pendingCount', () => {
  const items = [pr({ key: 'a' }), pr({ key: 'b', author_login: 'dependabot[bot]', author_is_bot: true }), pr({ key: 'c', author_login: 'Robo' })]
  const elsewhere = [pr({ key: 'd', reviewed_elsewhere_by: 'personal' })]
  const prefs = { hideBots: true, hideReviewedElsewhere: true, botLogins: [] }
  // Reviewed PRs still count (the inbox shows them); bots do not while hidden.
  assert.equal(prBadgeCount([...items, pr({ key: 'e', existing_run_id: 'r1' })], elsewhere, prefs), 3)
  assert.equal(prBadgeCount(items, elsewhere, { ...prefs, botLogins: ['robo'] }), 1, 'a login marked as bot')
  assert.equal(prBadgeCount(items, elsewhere, { ...prefs, hideBots: false }), 3)
  assert.equal(prBadgeCount(items, elsewhere, { ...prefs, hideReviewedElsewhere: false }), 3, 'shown, not a bot')
  assert.equal(prBadgeCount([], [], prefs), 0)
})

// ── Error codes ──────────────────────────────────────────────────────────────

test('fetch / account error codes map to words, never shown raw', () => {
  assert.equal(fetchErrorKey('prs', 'refresh_failed'), 'controller.prs.fetchFailed')
  assert.equal(fetchErrorKey('mentions', 'refresh_failed'), 'controller.mentions.fetchFailed')
  assert.equal(fetchErrorKey('prs', null), null)
  assert.equal(accountErrorKey('auth'), 'githubMentions.accountError.auth')
  assert.equal(accountErrorKey('rate_limited'), 'githubMentions.accountError.rate_limited')
  assert.equal(accountErrorKey('something_new'), 'githubMentions.accountError.failed')
})

// ── Wire ─────────────────────────────────────────────────────────────────────

test('pr_inbox frame: accounts and poll interval, absent from an older Host', () => {
  const p = parseStreamPayload({
    kind: 'pr_inbox',
    items: [],
    refreshing: false,
    accounts: [{ label: 'work', usable: true }, { label: 'x' }, { usable: true }],
    poll_minutes: 15,
  })
  assert.deepEqual(p.accounts, [{ label: 'work', usable: true }, { label: 'x', usable: false }])
  assert.equal(p.poll_minutes, 15)
  const old = parseStreamPayload({ kind: 'pr_inbox', items: [] })
  assert.deepEqual(old.accounts, [])
  assert.equal(old.poll_minutes, null)
})

test('mentions frame: account error codes, lookback, AI sorting and card times', () => {
  const p = parseStreamPayload({
    kind: 'mentions',
    items: [{
      key: 'acc:1', owner: 'o', repo: 'r', title: 't',
      trigger_avatar_url: 'https://avatars.example/u/1',
      mentioned_at: '2026-12-01T00:00:00Z',
      answered_at: '2026-12-02T00:00:00Z',
    }],
    account_errors: [{ account_label: 'personal', code: 'auth' }, { code: 'x' }],
    lookback_days: 7,
    ai_triage: false,
  })
  assert.deepEqual(p.account_errors, [{ account_label: 'personal', code: 'auth' }])
  assert.equal(p.lookback_days, 7)
  assert.equal(p.ai_triage, false)
  assert.equal(p.items[0].trigger_avatar_url, 'https://avatars.example/u/1')
  assert.equal(p.items[0].mentioned_at, '2026-12-01T00:00:00Z')
  assert.equal(p.items[0].answered_at, '2026-12-02T00:00:00Z')
  const old = parseStreamPayload({ kind: 'mentions', items: [] })
  assert.deepEqual(old.account_errors, [])
  assert.equal(old.lookback_days, null)
  assert.equal(old.ai_triage, null)
})

test('inbox_prompt frame and the settings commands', () => {
  assert.deepEqual(
    parseStreamPayload({ kind: 'inbox_prompt', prompt_kind: 'rereview', prompt: 'Again', saved_prompt_id: 'p1' }),
    { kind: 'inbox_prompt', prompt_kind: 'rereview', saved_prompt_id: 'p1', prompt: 'Again' },
  )
  assert.equal(parseStreamPayload({ kind: 'inbox_prompt', prompt_kind: 'other', prompt: 'x' }), null)
  assert.deepEqual(prInboxSetPollCmd(15), { kind: 'cmd', action: 'pr_inbox_set_poll', minutes: 15 })
  assert.deepEqual(prPromptGetCmd('review'), { kind: 'cmd', action: 'pr_prompt_get', prompt_kind: 'review' })
  assert.deepEqual(prPromptSetCmd('review', { savedPromptId: 'p1' }), {
    kind: 'cmd', action: 'pr_prompt_set', prompt_kind: 'review', saved_prompt_id: 'p1',
  })
  assert.deepEqual(prPromptSetCmd('rereview', { text: '' }), {
    kind: 'cmd', action: 'pr_prompt_set', prompt_kind: 'rereview', text: '',
  })
  assert.deepEqual(mentionsSetLookbackCmd(7), { kind: 'cmd', action: 'mentions_set_lookback', days: 7 })
  assert.deepEqual(mentionsSetAiTriageCmd(false), { kind: 'cmd', action: 'mentions_set_ai_triage', enabled: false })
  assert.deepEqual(mentionPromptSetCmd({ text: 'Check' }), { kind: 'cmd', action: 'mention_prompt_set', text: 'Check' })
})

// ── Stores ───────────────────────────────────────────────────────────────────

test('prStore: the interval rolls back when refused; a prompt resolves from the frame before its ack', async () => {
  let ack = null
  const sent = []
  const store = createPrStore((cmd, onAck) => { sent.push(cmd); ack = onAck; return true }, (r) => `msg:${r}`)
  store.apply(parseStreamPayload({ kind: 'pr_inbox', items: [], poll_minutes: 5 }))
  assert.equal(store.state.pollMinutes, 5)
  const refused = store.setPollMinutes(15)
  assert.equal(store.state.pollMinutes, 15, 'optimistic')
  ack(false, 'rate_limited')
  await assert.rejects(refused, /msg:rate_limited/)
  assert.equal(store.state.pollMinutes, 5)

  const loading = store.loadPrompt('rereview')
  assert.deepEqual(sent.at(-1), { kind: 'cmd', action: 'pr_prompt_get', prompt_kind: 'rereview' })
  // The Host sends the frame, then acks.
  store.apply(parseStreamPayload({ kind: 'inbox_prompt', prompt_kind: 'rereview', prompt: 'Again' }))
  store.apply(parseStreamPayload({ kind: 'inbox_prompt', prompt_kind: 'check', prompt: 'not mine' }))
  ack(true, null)
  assert.deepEqual(await loading, { saved_prompt_id: null, prompt: 'Again' })

  const offline = createPrStore(() => false, (r) => `msg:${r}`)
  await assert.rejects(offline.savePrompt('review', { text: 'x' }), /msg:not_connected/)
})

test('mentionsStore: lookback / AI sorting roll back when refused; the check prompt and account errors', async () => {
  let ack = null
  const store = createMentionsStore((_cmd, onAck) => { ack = onAck; return true }, (r) => `msg:${r}`)
  store.apply(parseStreamPayload({
    kind: 'mentions', items: [], lookback_days: 3, ai_triage: true,
    failed_accounts: ['personal'], account_errors: [{ account_label: 'personal', code: 'auth' }],
  }))
  assert.deepEqual(store.state.accountErrors, [{ account_label: 'personal', code: 'auth' }])
  const lookback = store.setLookbackDays(7)
  ack(false, 'malformed')
  await assert.rejects(lookback, /msg:malformed/)
  assert.equal(store.state.lookbackDays, 3)
  const triage = store.setAiTriage(false)
  ack(true, null)
  await triage
  assert.equal(store.state.aiTriage, false)

  const loading = store.loadPrompt()
  store.apply(parseStreamPayload({ kind: 'inbox_prompt', prompt_kind: 'check', prompt: 'Check', saved_prompt_id: 'p2' }))
  ack(true, null)
  assert.deepEqual(await loading, { saved_prompt_id: 'p2', prompt: 'Check' })
  store.reset()
  assert.equal(store.state.prompt, null)
  assert.equal(store.state.lookbackDays, null)
})
