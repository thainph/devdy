// Unit tests for lib/remoteDesktop/runMenuTarget.ts (the web session menu's target).
// Run: node --test src/lib/__tests__/runMenuTarget.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { menuRunView, targetFromHistory, targetFromRunInfo, targetFromWorker } from '../remoteDesktop/runMenuTarget.ts'

function info(over = {}) {
  return { id: 'r1', project_id: 'p1', title: ' Fix it ', type: 'session', status: 'done', live: false, ...over }
}

function hist(over = {}) {
  return {
    runId: 'h1',
    projectId: 'p1',
    projectName: 'Proj',
    runType: 'review_pr',
    refNumber: 12,
    title: null,
    refTitle: 'Add X',
    status: 'done',
    engine: 'claude',
    role: null,
    workerCount: 0,
    pinned: true,
    protected: false,
    unread: true,
    accountName: null,
    repoProvider: 'github',
    repoPath: 'o/r',
    lastActivityAt: '2026-06-01T10:00:00Z',
    ...over,
  }
}

test('a rail row: its state, its link, read state only once stopped', () => {
  const tg = targetFromRunInfo(info({ pinned: true, protected: true, web_url: 'https://github.com/o/r/pull/1' }), 'Fix it', true)
  assert.equal(tg.runId, 'r1')
  assert.equal(tg.projectId, 'p1')
  assert.equal(tg.title, 'Fix it')
  assert.equal(tg.pinned, true)
  assert.equal(tg.protected, true)
  assert.equal(tg.unread, true)
  assert.equal(tg.live, false)
  assert.equal(tg.webUrl, 'https://github.com/o/r/pull/1')
  const live = targetFromRunInfo(info({ status: 'running', live: true }), 'x', true)
  assert.equal(live.live, true)
  assert.equal(live.unread, null, 'a running session offers no read state')
  assert.equal(targetFromRunInfo(info({ title: '  ' }), 'x', false).title, null)
})

test('a leftover `running` row is not live: Delete, not Stop', () => {
  const tg = targetFromRunInfo(info({ status: 'running', live: false }), 'x', false)
  assert.equal(tg.live, false)
  assert.equal(tg.status, 'cancelled')
  assert.equal(menuRunView(tg).status, 'cancelled')
})

test('a History row links to its PR / issue like the desktop', () => {
  const tg = targetFromHistory(hist(), 'name', true)
  assert.equal(tg.webUrl, 'https://github.com/o/r/pull/12')
  assert.equal(tg.unread, true)
  assert.equal(tg.pinned, true)
  assert.equal(targetFromHistory(hist({ runType: 'session' }), 'n', false).webUrl, null)
  const running = targetFromHistory(hist({ status: 'running' }), 'n', true)
  assert.equal(running.live, true)
  assert.equal(running.unread, null)
})

test('a worker: from the run list when it is there, else what the wire says', () => {
  const w = { id: 'w1', title: 'Worker', status: 'running' }
  const bare = targetFromWorker(w, 'Worker', null)
  assert.deepEqual(
    { live: bare.live, pinned: bare.pinned, protected: bare.protected, unread: bare.unread, projectId: bare.projectId },
    { live: true, pinned: false, protected: false, unread: null, projectId: null },
  )
  const known = targetFromWorker(w, 'Worker', info({ id: 'w1', protected: true }))
  assert.equal(known.protected, true)
  assert.equal(known.unread, null, 'the worker menu offers no read state')
})

test('the shared menu items see the desktop status vocabulary', () => {
  const view = (over) => menuRunView({ ...targetFromRunInfo(info(), 'x', false), ...over }).status
  assert.equal(view({ live: true }), 'running')
  assert.equal(view({ status: 'error' }), 'failed')
  assert.equal(view({ status: 'failed' }), 'failed')
  assert.equal(view({ status: 'fetched' }), 'fetched')
  assert.equal(view({ status: 'idle' }), 'done')
})
