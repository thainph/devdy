// Unit tests for lib/awsBulkAdd.ts (bulk add of ~/.aws profiles, one SSO login per session).
// Run: node --test src/lib/__tests__/awsBulkAdd.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { groupBySsoSession, runBulkAdd } from '../awsBulkAdd.ts'

const SSO = 'SSO_LOGIN_REQUIRED'
const p = (name, ssoSession = null) => ({ name, ssoSession })

// Fake backend: a profile of a session that is not logged in throws SSO_LOGIN_REQUIRED.
function fakeDeps({ loggedIn = [], denied = [], loginFails = [] } = {}) {
  const sessions = new Set(loggedIn)
  const calls = { add: [], login: [], status: [] }
  return {
    calls,
    deps: {
      concurrency: 2,
      add: async (prof) => {
        calls.add.push(prof.name)
        await new Promise((r) => setTimeout(r, 1))
        if (prof.ssoSession && !sessions.has(prof.ssoSession)) throw new Error(SSO)
        if (denied.includes(prof.name)) throw new Error('AccessDenied')
      },
      ssoLogin: async (prof) => {
        calls.login.push(prof.ssoSession)
        if (loginFails.includes(prof.ssoSession)) throw new Error('AWS SSO login failed')
        sessions.add(prof.ssoSession)
      },
      isSsoLoginRequired: (e) => String(e).includes(SSO),
      onStatus: (name, status, error) => calls.status.push([name, status, error]),
    },
  }
}

const lastStatus = (calls, name) => calls.status.filter(([n]) => n === name).at(-1)

test('groupBySsoSession puts static keys first, then sessions in first-seen order', () => {
  const groups = groupBySsoSession([p('y1', 'y'), p('iam'), p('c1', 'c'), p('y2', 'y')])
  assert.deepEqual(groups.map((g) => [g.session, g.profiles.map((x) => x.name)]), [
    [null, ['iam']],
    ['y', ['y1', 'y2']],
    ['c', ['c1']],
  ])
})

test('groupBySsoSession drops the empty static group', () => {
  assert.deepEqual(groupBySsoSession([p('y1', 'y')]).map((g) => g.session), ['y'])
})

test('logs in once per expired session and adds every profile', async () => {
  const { deps, calls } = fakeDeps()
  const profiles = [p('iam'), p('y1', 'y'), p('y2', 'y'), p('y3', 'y'), p('c1', 'c'), p('c2', 'c')]
  const res = await runBulkAdd(profiles, deps)
  assert.deepEqual(calls.login, ['y', 'c'])
  assert.deepEqual(res.failed, [])
  assert.deepEqual(res.added.sort(), profiles.map((x) => x.name).sort())
  for (const x of profiles) assert.equal(lastStatus(calls, x.name)[1], 'added')
})

test('skips the login when the session is already signed in', async () => {
  const { deps, calls } = fakeDeps({ loggedIn: ['y'] })
  const res = await runBulkAdd([p('y1', 'y'), p('y2', 'y')], deps)
  assert.deepEqual(calls.login, [])
  assert.equal(res.added.length, 2)
})

test('a cancelled login fails only that session', async () => {
  const { deps, calls } = fakeDeps({ loginFails: ['y'] })
  const res = await runBulkAdd([p('iam'), p('y1', 'y'), p('y2', 'y'), p('c1', 'c')], deps)
  assert.deepEqual(res.failed.sort(), ['y1', 'y2'])
  assert.deepEqual(res.added.sort(), ['c1', 'iam'])
  assert.match(lastStatus(calls, 'y2')[2], /login failed/)
})

test('a non-SSO failure on the first profile still logs in for the rest', async () => {
  const { deps, calls } = fakeDeps({ loggedIn: ['y'], denied: ['y1'] })
  const res = await runBulkAdd([p('y1', 'y'), p('y2', 'y')], deps)
  assert.deepEqual(res.failed, ['y1'])
  assert.deepEqual(res.added, ['y2'])
  assert.match(lastStatus(calls, 'y1')[2], /AccessDenied/)
  assert.deepEqual(calls.login, [])
})

test('a denied probe moves on to the next profile before logging in', async () => {
  // y1 is denied for a non-SSO reason even after login; y2 triggers the login.
  const { deps, calls } = fakeDeps({ denied: ['y1'] })
  deps.add = async (prof) => {
    calls.add.push(prof.name)
    if (prof.name === 'y1') throw new Error('AccessDenied')
    if (!calls.login.includes('y')) throw new Error(SSO)
  }
  const res = await runBulkAdd([p('y1', 'y'), p('y2', 'y'), p('y3', 'y')], deps)
  assert.deepEqual(calls.login, ['y'])
  assert.deepEqual(res.failed, ['y1'])
  assert.deepEqual(res.added.sort(), ['y2', 'y3'])
})

test('statuses walk queued → login → adding → added', async () => {
  const { deps, calls } = fakeDeps()
  await runBulkAdd([p('y1', 'y')], deps)
  assert.deepEqual(calls.status.map(([, s]) => s), ['queued', 'adding', 'login', 'adding', 'added'])
})
