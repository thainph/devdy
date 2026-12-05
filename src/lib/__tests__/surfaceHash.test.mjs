// Unit tests for lib/remoteDesktop/surfaceHash.ts (web desktop layout routes).
// Run: node --test src/lib/__tests__/surfaceHash.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  DEFAULT_SURFACE,
  isRouteOrEmptyHash,
  paneKeyOf,
  runIdOf,
  parseSurfaceHash,
  refForEntry,
  sameSurface,
  surfaceHash,
  surfaceRefKey,
} from '../remoteDesktop/surfaceHash.ts'

test('pages, surfaces and sessions parse', () => {
  assert.deepEqual(parseSurfaceHash('#/dashboard'), { kind: 'page', page: 'dashboard' })
  assert.deepEqual(parseSurfaceHash('#/pr-inbox'), { kind: 'surface', surface: 'prInbox', params: {} })
  assert.deepEqual(parseSurfaceHash('#/github-mentions'), { kind: 'surface', surface: 'mentions', params: {} })
  assert.deepEqual(parseSurfaceHash('#/p/proj-1'), { kind: 'project', projectId: 'proj-1', runId: null })
  assert.deepEqual(parseSurfaceHash('#/p/proj-1/run/run-9'), { kind: 'project', projectId: 'proj-1', runId: 'run-9' })
})

test('surface params keep only the keys the surface understands', () => {
  assert.deepEqual(parseSurfaceHash('#/slack?id=t1&junk=x&projectId=p'), {
    kind: 'surface',
    surface: 'slack',
    params: { id: 't1', projectId: 'p' },
  })
})

test('non-routes are null: pairing links, unknown paths, malformed sessions', () => {
  for (const h of ['', '#', '#relay_url=wss%3A%2F%2Fx&run_id=r', '#{"a":1}', '#/nope', '#/p/', '#/p/a/run', '#/p/a/x/b', '#/p/%E0%A4%A']) {
    assert.equal(parseSurfaceHash(h), null, h)
  }
})

test('hash round-trips, ids are encoded', () => {
  const refs = [
    DEFAULT_SURFACE,
    { kind: 'page', page: 'settings' },
    { kind: 'surface', surface: 'radar', params: { project: 'a b' } },
    { kind: 'surface', surface: 'todos', params: { projectId: 'p', id: 'x' } },
    { kind: 'project', projectId: 'p/1', runId: null },
    { kind: 'project', projectId: 'p1', runId: 'r#2' },
  ]
  for (const ref of refs) assert.deepEqual(parseSurfaceHash(surfaceHash(ref)), ref)
  assert.equal(surfaceHash({ kind: 'project', projectId: 'p/1', runId: null }), '#/p/p%2F1')
  assert.equal(surfaceHash({ kind: 'surface', surface: 'todos', params: { projectId: 'p', id: 'x' } }), '#/todos?id=x&projectId=p')
})

test('tab keys match the workspace store', () => {
  assert.equal(surfaceRefKey({ kind: 'project', projectId: 'p1', runId: 'r' }), 'project:p1')
  assert.equal(surfaceRefKey({ kind: 'surface', surface: 'prInbox', params: {} }), 'surface:prInbox')
  assert.equal(surfaceRefKey({ kind: 'page', page: 'dashboard' }), 'page:/dashboard')
})

test('workspace entries map back to refs', () => {
  assert.deepEqual(refForEntry({ type: 'project', projectId: 'p', lastRunId: 'r' }), { kind: 'project', projectId: 'p', runId: 'r' })
  assert.deepEqual(refForEntry({ type: 'surface', id: 'surface:slack', surface: 'slack', params: { id: 't' } }), {
    kind: 'surface',
    surface: 'slack',
    params: { id: 't' },
  })
  assert.deepEqual(refForEntry({ type: 'page', id: 'page:/processes', path: '/processes', fullPath: '/processes' }), {
    kind: 'page',
    page: 'processes',
  })
  assert.equal(refForEntry({ type: 'page', id: 'page:/stats', path: '/stats', fullPath: '/stats' }), null)
  assert.deepEqual(refForEntry({ type: 'page', id: 'page:/skills', path: '/skills', fullPath: '/skills?id=s1' }), {
    kind: 'page',
    page: 'skills',
    params: { id: 's1' },
  })
})

test('pane keys and sameness', () => {
  assert.equal(paneKeyOf({ kind: 'project', projectId: 'p', runId: null }), 'run')
  assert.equal(paneKeyOf({ kind: 'surface', surface: 'slack', params: {} }), 'slack')
  assert.equal(paneKeyOf(DEFAULT_SURFACE), 'dashboard')
  assert.ok(sameSurface({ kind: 'page', page: 'dashboard' }, DEFAULT_SURFACE))
  assert.ok(!sameSurface({ kind: 'project', projectId: 'p', runId: 'a' }, { kind: 'project', projectId: 'p', runId: 'b' }))
  assert.ok(sameSurface(null, null))
})

test('a session without a project has its own route and no tab', () => {
  const ref = { kind: 'run', runId: 'w/1' }
  assert.equal(surfaceHash(ref), '#/run/w%2F1')
  assert.deepEqual(parseSurfaceHash('#/run/w%2F1'), ref)
  assert.equal(parseSurfaceHash('#/run/'), null)
  assert.equal(parseSurfaceHash('#/run/a/b'), null)
  assert.equal(paneKeyOf(ref), 'run')
  assert.equal(surfaceRefKey(ref), 'run:w/1')
  assert.equal(runIdOf(ref), 'w/1')
  assert.equal(runIdOf({ kind: 'project', projectId: 'p', runId: 'r' }), 'r')
  assert.equal(runIdOf(DEFAULT_SURFACE), null)
})

test('only empty or route hashes may be rewritten', () => {
  assert.ok(isRouteOrEmptyHash(''))
  assert.ok(isRouteOrEmptyHash('#'))
  assert.ok(isRouteOrEmptyHash('#/dashboard'))
  assert.ok(!isRouteOrEmptyHash('#relay_url=wss%3A%2F%2Fx&run_id=r'))
  assert.ok(!isRouteOrEmptyHash('#/nope'))
})

test('the About page (shortcuts) is a web page route', () => {
  assert.deepEqual(parseSurfaceHash('#/about'), { kind: 'page', page: 'about' })
  assert.equal(surfaceHash({ kind: 'page', page: 'about' }), '#/about')
  assert.equal(paneKeyOf({ kind: 'page', page: 'about' }), 'about')
  assert.deepEqual(refForEntry({ type: 'page', id: 'page:/about', path: '/about', fullPath: '/about' }), {
    kind: 'page',
    page: 'about',
  })
})

test('a page keeps its own params in the hash and its tab', async () => {
  const { pageFullPath, pageRef } = await import('../remoteDesktop/surfaceHash.ts')
  const r = parseSurfaceHash('#/processes?from=dashboard&filter=leftovers&x=1')
  assert.deepEqual(r, { kind: 'page', page: 'processes', params: { filter: 'leftovers', from: 'dashboard' } })
  assert.equal(surfaceHash(r), '#/processes?filter=leftovers&from=dashboard')
  assert.equal(surfaceRefKey(r), 'page:/processes', 'one tab whatever the filter')
  assert.deepEqual(parseSurfaceHash('#/dashboard?filter=x'), { kind: 'page', page: 'dashboard' }, 'unknown params dropped')
  assert.equal(pageFullPath('projects', { settings: 'p1' }), '/projects?settings=p1')
  assert.deepEqual(
    refForEntry({ type: 'page', id: 'page:/processes', path: '/processes', fullPath: '/processes?filter=sessions' }),
    { kind: 'page', page: 'processes', params: { filter: 'sessions' } },
  )
  assert.deepEqual(pageRef('processes', {}), { kind: 'page', page: 'processes' })
})
