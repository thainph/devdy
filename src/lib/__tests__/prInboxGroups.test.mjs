import { test } from 'node:test'
import assert from 'node:assert/strict'
import { groupPrInbox, PR_GROUP_BY_OPTIONS } from '../prInboxGroups.ts'

test('prInboxGroups re-exports groupPrInbox', () => {
  const result = groupPrInbox([], { groupBy: 'none', hideBots: false, isBot: () => false })
  assert.deepEqual(result.groups.length, 0)
  assert.equal(result.visibleCount, 0)
})

test('prInboxGroups re-exports PR_GROUP_BY_OPTIONS', () => {
  assert.ok(Array.isArray(PR_GROUP_BY_OPTIONS))
  assert.ok(PR_GROUP_BY_OPTIONS.includes('none'))
  assert.ok(PR_GROUP_BY_OPTIONS.includes('project'))
})

test('groupPrInbox returns single all-group for a list of PRs', () => {
  const pr = {
    account_id: 'acct-1',
    account_label: 'work',
    owner: 'acme',
    repo: 'web',
    number: 1,
    title: 'Test PR',
    html_url: 'https://github.com/acme/web/pull/1',
    author_login: 'alice',
    author_avatar_url: null,
    author_is_bot: false,
    draft: false,
    labels: [],
    updated_at: '2026-06-01T00:00:00Z',
    mapped: true,
    project_id: 'proj-1',
    repo_id: null,
    project_name: 'web',
    existing_run_id: null,
    existing_run_status: null,
    reviewer_accounts: [{ account_id: 'acct-1', account_label: 'work' }],
    requested_reviewers: [],
    updated_since_review: false,
  }
  const result = groupPrInbox([pr], { groupBy: 'none', hideBots: false, isBot: () => false })
  assert.equal(result.groups.length, 1)
  assert.equal(result.visibleCount, 1)
  assert.equal(result.groups[0].items[0].title, 'Test PR')
})
