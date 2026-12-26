// Unit tests for lib/deviceSyncRemote.ts (device sync from the Remote Control web client).
// Run: node --test src/lib/__tests__/deviceSyncRemote.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { SYNC_CATEGORY_KEYS } from '../deviceSync.ts'
import {
  DESKTOP_ONLY_SYNC_CATEGORIES,
  WEB_SYNC_CATEGORIES,
  applyBlock,
  defaultWebCategories,
  deviceSelectable,
  isWebSyncCategory,
  parseDeviceSyncFrame,
  planKeptAfterApplyFailure,
  remoteSyncErrorKey,
  stepAfterFailure,
  webCategoryKeys,
} from '../deviceSyncRemote.ts'

test('every category is either web or desktop-only, never both', () => {
  for (const k of SYNC_CATEGORY_KEYS) {
    const web = WEB_SYNC_CATEGORIES.includes(k)
    const desk = DESKTOP_ONLY_SYNC_CATEGORIES.includes(k)
    assert.ok(web !== desk, k)
  }
  assert.deepEqual([...DESKTOP_ONLY_SYNC_CATEGORIES].sort(), ['accounts', 'mcpServers', 'secretNotes', 'settings', 'vpsServers'])
})

test('the web starts with the web categories ticked and never sends a desktop-only one', () => {
  const c = defaultWebCategories()
  assert.deepEqual(webCategoryKeys(c), ['todos', 'notes', 'slackThreads', 'skillsRules', 'projects'])
  for (const k of DESKTOP_ONLY_SYNC_CATEGORIES) assert.equal(c[k], false, k)
  // Even if a desktop-only flag got set somehow, it is not sent.
  const forced = { ...c, settings: true, accounts: true, notes: false }
  assert.deepEqual(webCategoryKeys(forced), ['todos', 'slackThreads', 'skillsRules', 'projects'])
  assert.equal(isWebSyncCategory('settings'), false)
  assert.equal(isWebSyncCategory('todos'), true)
})

test('only devices with a remembered key are selectable', () => {
  assert.equal(deviceSelectable({ hasSavedKey: true }), true)
  assert.equal(deviceSelectable({ hasSavedKey: false }), false)
})

test('error codes map to i18n keys, never raw text', () => {
  assert.equal(remoteSyncErrorKey('saved_password_rejected'), 'deviceSync.errors.saved_password_rejected')
  assert.equal(remoteSyncErrorKey('password_required'), 'deviceSync.errors.password_required')
  assert.equal(remoteSyncErrorKey('device_offline'), 'deviceSync.errors.device_offline')
  assert.equal(remoteSyncErrorKey('desktop_only'), 'controller.deviceSync.errors.desktop_only')
  assert.equal(remoteSyncErrorKey('project_match_required'), 'controller.deviceSync.errors.project_match_required')
  assert.equal(remoteSyncErrorKey('connection_lost'), 'controller.deviceSync.errors.connection_lost')
  assert.equal(remoteSyncErrorKey('keychain: /Users/x denied'), 'controller.deviceSync.errors.sync_failed')
  assert.equal(remoteSyncErrorKey(null), 'controller.deviceSync.errors.sync_failed')
})

test('a plan with an unresolved project cannot be applied from the web', () => {
  assert.equal(applyBlock({ projects: [] }), null)
  assert.equal(applyBlock({}), null)
  for (const status of ['ambiguous', 'nameConflict', 'duplicate']) {
    assert.equal(applyBlock({ projects: [{ status }] }), 'project_match_required', status)
  }
  for (const status of ['mapped', 'repo', 'name', 'skipped', 'unmatched', 'create']) {
    assert.equal(applyBlock({ projects: [{ status }] }), null, status)
  }
})

test('a failed step goes back one step; the plan survives only refusals before it was taken', () => {
  assert.equal(stepAfterFailure('analyzing'), 'categories')
  assert.equal(stepAfterFailure('applying'), 'review')
  assert.equal(stepAfterFailure('devices'), 'devices')
  for (const c of ['busy', 'sync_in_progress', 'project_match_required', 'desktop_only']) assert.ok(planKeptAfterApplyFailure(c), c)
  for (const c of ['plan_expired', 'sync_failed', '', null]) assert.ok(!planKeptAfterApplyFailure(c), String(c))
})

test('device list frames narrow and keep only booleans about keys', () => {
  const f = parseDeviceSyncFrame({
    kind: 'device_sync_devices',
    ok: true,
    devices: [
      { device_id: 'dev-b', alias: 'mac', app_version: '1.2', has_saved_key: true },
      { device_id: 'dev-c', alias: '', app_version: '', has_saved_key: 'yes' },
      { alias: 'no id' },
    ],
    last: { at: '2026-12-01T10:00:00Z', sourceDeviceId: 'dev-b', sourceAlias: 'mac', categories: 3, created: 1, updated: 2, deleted: 0 },
  })
  assert.equal(f.kind, 'device_sync_devices')
  assert.equal(f.ok, true)
  assert.deepEqual(f.devices, [
    { deviceId: 'dev-b', alias: 'mac', appVersion: '1.2', hasSavedKey: true },
    { deviceId: 'dev-c', alias: '', appVersion: '', hasSavedKey: false },
  ])
  assert.equal(f.last.created, 1)
  assert.equal(f.error, null)
  const bad = parseDeviceSyncFrame({ kind: 'device_sync_devices', ok: false, error: 'relay_unreachable' })
  assert.equal(bad.error, 'relay_unreachable')
  assert.deepEqual(bad.devices, [])
})

test('progress and result frames', () => {
  assert.deepEqual(parseDeviceSyncFrame({ kind: 'device_sync_progress', request_id: 'r1', phase: 'downloading', received: 5, total: 10 }), {
    kind: 'device_sync_progress', request_id: 'r1', progress: { phase: 'downloading', received: 5, total: 10 },
  })
  assert.equal(parseDeviceSyncFrame({ kind: 'device_sync_progress', request_id: 'r1', phase: 'weird' }).progress.phase, 'connecting')
  assert.equal(parseDeviceSyncFrame({ kind: 'device_sync_progress' }), null)

  const plan = { planId: 'p1', sourceDeviceId: 'dev-b', sourceAlias: 'mac', firstSync: false, categories: [], conflicts: [] }
  const ok = parseDeviceSyncFrame({ kind: 'device_sync_result', request_id: 'r1', op: 'analyze', ok: true, plan })
  assert.equal(ok.ok, true)
  assert.equal(ok.plan.planId, 'p1')
  assert.deepEqual(ok.plan.notSent, [])
  assert.deepEqual(ok.plan.projects, [])
  // ok without a usable plan is a failure.
  const broken = parseDeviceSyncFrame({ kind: 'device_sync_result', request_id: 'r1', op: 'analyze', ok: true, plan: { nope: 1 } })
  assert.equal(broken.ok, false)
  assert.equal(broken.error, 'sync_failed')
  const applied = parseDeviceSyncFrame({ kind: 'device_sync_result', request_id: 'r2', op: 'apply', ok: true, report: { counts: { todos: { created: 1 } }, warnings: [] } })
  assert.equal(applied.ok, true)
  assert.equal(applied.report.counts.todos.created, 1)
  const failed = parseDeviceSyncFrame({ kind: 'device_sync_result', request_id: 'r2', op: 'apply', ok: false, error: 'busy' })
  assert.equal(failed.error, 'busy')
  assert.equal(parseDeviceSyncFrame({ kind: 'device_sync_result', request_id: 'r2', op: 'undo', ok: true }), null)
  assert.equal(parseDeviceSyncFrame({ kind: 'other' }), null)
})
