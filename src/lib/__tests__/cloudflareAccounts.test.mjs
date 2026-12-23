// Unit tests for lib/cloudflareAccounts.ts (Settings → Cloudflare accounts).
// Run: node --test src/lib/__tests__/cloudflareAccounts.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  CLOUDFLARE_SCOPE_PRESETS,
  cloudflareAccountDisplay,
  isCloudflareLoginRequired,
  isCloudflareWranglerMissing,
  normalizeCloudflareAccount,
  normalizeManagedWranglerStatus,
  scopePresetOf,
  withCloudflareLinks,
} from '../cloudflareAccounts.ts'

test('error sentinels match the uppercase command error prefixes', () => {
  assert.equal(isCloudflareLoginRequired('CLOUDFLARE_LOGIN_REQUIRED: sign in again'), true)
  assert.equal(isCloudflareLoginRequired(new Error('CLOUDFLARE_LOGIN_REQUIRED')), true)
  assert.equal(isCloudflareLoginRequired('cloudflare_login_required'), false)
  assert.equal(isCloudflareWranglerMissing('CLOUDFLARE_WRANGLER_MISSING: install it'), true)
  assert.equal(isCloudflareWranglerMissing('CLOUDFLARE_LOGIN_REQUIRED'), false)
})

test('presets go narrowest first and deploy extends read', () => {
  assert.deepEqual(CLOUDFLARE_SCOPE_PRESETS.map((p) => p.id), ['read', 'deploy', 'full'])
  const [read, deploy, full] = CLOUDFLARE_SCOPE_PRESETS
  assert.ok(read.scopes.includes('offline_access'))
  assert.ok(read.scopes.every((s) => deploy.scopes.includes(s)))
  assert.ok(deploy.scopes.includes('workers_scripts:write'))
  assert.ok(!read.scopes.some((s) => s.endsWith(':write')))
  assert.deepEqual(full.scopes, [])
})

test('scopePresetOf recognises a preset regardless of order', () => {
  const read = [...CLOUDFLARE_SCOPE_PRESETS[0].scopes].reverse()
  assert.equal(scopePresetOf(read), 'read')
  assert.equal(scopePresetOf(CLOUDFLARE_SCOPE_PRESETS[1].scopes), 'deploy')
  assert.equal(scopePresetOf(['account:read']), null)
  assert.equal(scopePresetOf([]), null)
})

test('normalizeCloudflareAccount reads camelCase and tolerates snake_case', () => {
  const camel = normalizeCloudflareAccount({
    id: 'a1', label: 'prod', authMethod: 'oauth', cfAccountId: 'cf1', cfAccountName: 'Acme',
    userEmail: 'u@example.com', scopes: ['account:read'], wranglerVersion: '4.177.0', tags: null,
    lastValidatedAt: '2026-01-01T00:00:00Z', createdAt: '2025-12-01T00:00:00Z', loggedIn: true,
  })
  const snake = normalizeCloudflareAccount({
    id: 'a1', label: 'prod', auth_method: 'oauth', cf_account_id: 'cf1', cf_account_name: 'Acme',
    user_email: 'u@example.com', scopes: ['account:read'], wrangler_version: '4.177.0', tags: null,
    last_validated_at: '2026-01-01T00:00:00Z', created_at: '2025-12-01T00:00:00Z', logged_in: true,
  })
  assert.deepEqual(camel, snake)
  assert.equal(camel.cfAccountId, 'cf1')
  assert.equal(camel.loggedIn, true)
  const empty = normalizeCloudflareAccount({ id: 'b', label: 'x', cfAccountId: '' })
  assert.equal(empty.cfAccountId, null)
  assert.deepEqual(empty.scopes, [])
  assert.equal(empty.loggedIn, false)
})

test('managed wrangler status and account display', () => {
  assert.deepEqual(
    normalizeManagedWranglerStatus({ installed: true, version: '4.177.0', pinnedVersion: '4.177.0', supported: true }),
    { installed: true, version: '4.177.0', pinnedVersion: '4.177.0', supported: true },
  )
  assert.deepEqual(
    normalizeManagedWranglerStatus({ installed: false, version: null, pinned_version: '4.177.0', supported: false }),
    { installed: false, version: null, pinnedVersion: '4.177.0', supported: false },
  )
  assert.equal(cloudflareAccountDisplay({ cfAccountId: 'cf1', cfAccountName: 'Acme' }), 'Acme')
  assert.equal(cloudflareAccountDisplay({ cfAccountId: 'cf1', cfAccountName: null }), 'cf1')
  assert.equal(cloudflareAccountDisplay({ cfAccountId: null, cfAccountName: null }), null)
})

test('withCloudflareLinks fills project link fields from either casing or an older backend', () => {
  assert.deepEqual(
    withCloudflareLinks({ id: 'p', cloudflare_account_id: 'a', cloudflare_account_ids: ['a', 'b'] }),
    { id: 'p', cloudflare_account_id: 'a', cloudflare_account_ids: ['a', 'b'] },
  )
  assert.deepEqual(
    withCloudflareLinks({ id: 'p', cloudflareAccountId: 'a', cloudflareAccountIds: ['a'] }),
    { id: 'p', cloudflareAccountId: 'a', cloudflareAccountIds: ['a'], cloudflare_account_id: 'a', cloudflare_account_ids: ['a'] },
  )
  assert.deepEqual(withCloudflareLinks({ id: 'p' }), { id: 'p', cloudflare_account_id: null, cloudflare_account_ids: [] })
})

test('update args always carry the fields the caller is not changing', async () => {
  const { cloudflareUpdateArgs } = await import('../cloudflareAccounts.ts')
  const cur = { id: 'a1', label: 'Work', tags: 'prod', cfAccountId: 'cf1' }
  assert.deepEqual(cloudflareUpdateArgs(cur, { cfAccountId: 'cf2' }), { id: 'a1', label: 'Work', tags: 'prod', cfAccountId: 'cf2' })
  assert.deepEqual(cloudflareUpdateArgs(cur, { label: 'New', tags: 'x' }), { id: 'a1', label: 'New', tags: 'x', cfAccountId: 'cf1' })
  // Explicit clears still go through.
  assert.deepEqual(cloudflareUpdateArgs(cur, { cfAccountId: null, tags: '' }), { id: 'a1', label: 'Work', tags: '', cfAccountId: null })
  // A blank label keeps the current one.
  assert.equal(cloudflareUpdateArgs(cur, { label: '  ' }).label, 'Work')
  assert.deepEqual(cloudflareUpdateArgs({ ...cur, tags: null, cfAccountId: null }, {}), { id: 'a1', label: 'Work', tags: null, cfAccountId: null })
})
