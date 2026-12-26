// Settings → Storage helpers.
// Run: node --test src/lib/__tests__/storage.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { cleanErrorCode, cleanPreview, ignoredSummary, reclaimable, reportTotal, sumUsage, RETENTION_OPTIONS, DEFAULT_RETENTION_DAYS } from '../storage.ts'
import { formatBytes } from '../engines.ts'

const u = (bytes, files) => ({ bytes, files })
const wt = (path, usage, artifacts, deleteBlocker = null) => ({
  projectId: 'p1', projectName: 'Shop', path, name: path.split('/').pop(), usage, artifacts,
  artifactsSkipped: 0,
  git: { dirty: false, ignoredFiles: [], ignoredCount: 0, uniqueCommits: 0, branchOnlyCommits: 0, branch: null, gitReadable: false, standaloneRepo: false }, deleteBlocker,
})
const report = {
  runLogs: [
    { projectId: 'p1', projectName: 'Shop', total: u(1000, 10), cleanable: u(300, 3) },
    { projectId: 'p2', projectName: 'Blog', total: u(500, 5), cleanable: u(100, 1) },
  ],
  retentionDays: 30,
  syncBackups: [{ projectId: 'p1', projectName: 'Shop', usage: u(50, 2) }],
  worktrees: [wt('/p/.devdy/worktrees/a', u(9000, 90), u(8000, 80)), wt('/p/.devdy/worktrees/b', u(700, 7), u(0, 0), 'unique_commits')],
  appLogs: { total: u(40, 4), cleanable: u(30, 3) },
  dbBackups: { total: u(20, 1), cleanable: u(20, 1) },
  legacyBackups: { total: u(10, 2), cleanable: u(10, 2) },
  claudeTranscripts: u(5000, 50),
  codexAccounts: u(2000, 20),
  engines: u(100000, 3),
  tools: u(4000, 4),
}

test('sumUsage adds bytes and files', () => {
  assert.deepEqual(sumUsage([]), u(0, 0))
  assert.deepEqual(sumUsage([u(1, 2), u(3, 4)]), u(4, 6))
})

test('the confirm dialog counts exactly what the target deletes', () => {
  assert.deepEqual(cleanPreview(report, { kind: 'run_logs' }), u(400, 4))
  assert.deepEqual(cleanPreview(report, { kind: 'run_logs', projectId: 'p2' }), u(100, 1))
  assert.deepEqual(cleanPreview(report, { kind: 'sync_backup' }), u(50, 2))
  assert.deepEqual(cleanPreview(report, { kind: 'app_logs' }), u(30, 3))
  assert.deepEqual(cleanPreview(report, { kind: 'db_backups' }), u(20, 1))
  assert.deepEqual(cleanPreview(report, { kind: 'legacy_backups' }), u(10, 2))
  assert.deepEqual(cleanPreview(report, { kind: 'worktree_artifacts', path: '/p/.devdy/worktrees/a' }), u(8000, 80))
  assert.deepEqual(cleanPreview(report, { kind: 'worktree_delete', path: '/p/.devdy/worktrees/a' }), u(9000, 90))
  assert.deepEqual(cleanPreview(report, { kind: 'worktree_delete', path: '/nope' }), u(0, 0))
})

test('totals: everything measured vs. what cleaning frees (worktrees by artifacts only)', () => {
  assert.equal(reportTotal(report).bytes, 1000 + 500 + 50 + 9000 + 700 + 40 + 20 + 10 + 5000 + 2000 + 100000 + 4000)
  assert.equal(reclaimable(report).bytes, 300 + 100 + 50 + 8000 + 0 + 30 + 20 + 10)
})

test('retention choices include off and the 30-day default', () => {
  assert.deepEqual([...RETENTION_OPTIONS], [0, 7, 14, 30, 90])
  assert.ok(RETENTION_OPTIONS.includes(DEFAULT_RETENTION_DAYS))
})

test('cleanup errors map to known codes, anything else to other', () => {
  assert.equal(cleanErrorCode('unique_commits'), 'unique_commits')
  assert.equal(cleanErrorCode('not_abandoned'), 'not_abandoned')
  assert.equal(cleanErrorCode('git: something /Users/x failed'), 'other')
  assert.equal(cleanErrorCode(new Error('x')), 'other')
})

test('size formatting', () => {
  assert.equal(formatBytes(0), '0 B')
  assert.equal(formatBytes(512), '512 B')
  assert.equal(formatBytes(1536), '1.5 KB')
  assert.equal(formatBytes(5 * 1024 * 1024), '5 MB')
  assert.equal(formatBytes(3 * 1024 ** 3), '3.00 GB')
})

test('ignored files a delete would lose are listed briefly', () => {
  const git = { ignoredFiles: ['.env.local', 'notes.md'], ignoredCount: 2 }
  assert.equal(ignoredSummary(git), '.env.local, notes.md')
  assert.equal(ignoredSummary({ ignoredFiles: ['a', 'b', 'c', 'd', 'e'], ignoredCount: 8 }), 'a, b, c, d, e +3')
  assert.equal(ignoredSummary({ ignoredFiles: null, ignoredCount: 0 }), '')
  assert.equal(cleanErrorCode('ignored_files'), 'ignored_files')
  assert.equal(cleanErrorCode('standalone_repo'), 'standalone_repo')
})
