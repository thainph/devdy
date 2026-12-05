// Unit tests for lib/issueRefUrl.ts ("Fetch Issue / PR": the pasted link).
// Run: node --test src/lib/__tests__/issueRefUrl.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { FETCH_ERROR_CODES, fetchErrorKey, findRepoBySlug, parseIssueOrPrUrl, repoSlug } from '../issueRefUrl.ts'

test('GitHub links: PR, issue, GHE, trailing parts, no scheme', () => {
  assert.deepEqual(parseIssueOrPrUrl('https://github.com/acme/web/pull/42'), { number: 42, kind: 'pr', slug: 'acme/web' })
  assert.deepEqual(parseIssueOrPrUrl('  github.com/acme/web/issues/7 '), { number: 7, kind: 'issue', slug: 'acme/web' })
  assert.deepEqual(parseIssueOrPrUrl('https://ghe.corp/Acme/Web/PULL/3/files'), { number: 3, kind: 'pr', slug: 'Acme/Web' })
})

test('GitLab links keep the subgroup path', () => {
  assert.deepEqual(parseIssueOrPrUrl('https://gitlab.com/g/sub/proj/-/merge_requests/9'), {
    number: 9,
    kind: 'pr',
    slug: 'g/sub/proj',
  })
  assert.deepEqual(parseIssueOrPrUrl('gitlab.example/g/p/-/issues/5'), { number: 5, kind: 'issue', slug: 'g/p' })
})

test('a bare number or anything else is not a link', () => {
  for (const bad of ['', '#42', '42', 'https://github.com/acme/web', 'https://github.com/acme/web/commit/1', 'acme/web/pull/1']) {
    assert.equal(parseIssueOrPrUrl(bad), null, bad)
  }
})

test('repo slugs as a link spells them, matched case-insensitively', () => {
  assert.equal(repoSlug({ provider: 'github', github_owner: 'o', github_repo: 'r' }), 'o/r')
  assert.equal(repoSlug({ provider: 'github', github_owner: 'o', github_repo: null }), null)
  assert.equal(repoSlug({ provider: 'gitlab', gitlab_project_path: 'g/p' }), 'g/p')
  const repos = [
    { id: 'a', slug: 'acme/web' },
    { id: 'b', slug: null },
  ]
  assert.equal(findRepoBySlug(repos, 'ACME/Web', (r) => r.slug)?.id, 'a')
  assert.equal(findRepoBySlug(repos, 'other/web', (r) => r.slug), null)
})

test('fetch refusals map to their own message keys; other codes do not', () => {
  for (const code of FETCH_ERROR_CODES) assert.equal(fetchErrorKey(code), `remoteRun.fetchError.${code}`)
  for (const code of ['not_found', 'rate_limited', 'action_failed', 'no_linked_issue', '']) assert.equal(fetchErrorKey(code), null, code)
})
