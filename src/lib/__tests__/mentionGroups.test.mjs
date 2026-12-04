import { test } from 'node:test'
import assert from 'node:assert/strict'
import { groupMentions, splitByCategory, MENTION_CATEGORIES, categoryOf } from '../mentionGroups.ts'

/** @returns {import('../mentionGroups.ts').MentionItem} */
function makeMention(overrides = {}) {
  return {
    key: 'acct-1:thread-1',
    thread_id: 'thread-1',
    account_id: 'acct-1',
    account_label: 'work',
    account_login: 'alice',
    reason: 'mention',
    unread: true,
    kind: 'Issue',
    owner: 'acme',
    repo: 'api',
    number: 10,
    title: 'Bug: crash on login',
    html_url: 'https://github.com/acme/api/issues/10',
    updated_at: '2026-06-01T00:00:00Z',
    trigger: null,
    newer_comments: 0,
    answered: false,
    answered_at: null,
    project_id: 'proj-1',
    repo_id: null,
    project_name: 'api',
    existing_run_id: null,
    existing_run_status: null,
    state: 'open',
    reacted: false,
    user_is_author: false,
    audience: 1,
    cc: false,
    later: [],
    checked_at: '2026-06-01T00:00:00Z',
    category: 'reply',
    category_source: 'auto',
    category_reason: null,
    summary: null,
    triage_pending: false,
    ...overrides,
  }
}

test('mentionGroups re-exports groupMentions', () => {
  const groups = groupMentions([], 'none')
  assert.deepEqual(groups, [])
})

test('mentionGroups re-exports splitByCategory', () => {
  const item = makeMention({ category: 'reply' })
  const split = splitByCategory([item])
  assert.equal(split.reply.length, 1)
  assert.equal(split.fyi.length, 0)
  assert.equal(split.done.length, 0)
})

test('mentionGroups re-exports MENTION_CATEGORIES', () => {
  assert.ok(Array.isArray(MENTION_CATEGORIES))
  assert.deepEqual(MENTION_CATEGORIES, ['reply', 'fyi', 'done'])
})

test('categoryOf returns category from item', () => {
  const item = makeMention({ category: 'fyi' })
  assert.equal(categoryOf(item), 'fyi')
})
