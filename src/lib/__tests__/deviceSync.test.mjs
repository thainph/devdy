// Unit tests for lib/deviceSync.ts.
// Run: node --test src/lib/__tests__/deviceSync.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import {
  SYNC_CATEGORY_KEYS,
  carrySshKeysFrom,
  impactKindWords,
  impactGroups,
  canUndo,
  chooseCategory,
  choiceCounts,
  defaultSide,
  conflictFields,
  conflictsByCategory,
  initialChoices,
  carryChoices,
  needsReview,
  PROJECT_CREATE,
  projectChoiceOptions,
  projectChoiceValue,
  projectGroups,
  projectNeedsChoice,
  PROJECT_SKIP,
  unresolvedProjects,
  isTextField,
  lineDiff,
  planTotals,
  SYNC_GROUPS,
  compactReport,
  deviceLabels,
  groupState,
  needsRelogin,
  syncDay,
  SYNC_ERROR_CODES,
  defaultCategories,
  deviceLabel,
  groupWarnings,
  loginFor,
  isDeviceGone,
  normalizeWarning,
  progressPercent,
  reportRows,
  reportTotals,
  selectedCategories,
  syncErrorCode,
} from '../deviceSync.ts'

test('defaultCategories ticks every category, nothing else', () => {
  const c = defaultCategories()
  assert.deepEqual(Object.keys(c), [...SYNC_CATEGORY_KEYS])
  assert.ok(SYNC_CATEGORY_KEYS.every(k => c[k] === true))
  assert.deepEqual(selectedCategories(c), [...SYNC_CATEGORY_KEYS])
})

test('selectedCategories keeps category order', () => {
  const c = defaultCategories()
  for (const k of SYNC_CATEGORY_KEYS) c[k] = false
  c.accounts = true
  c.todos = true
  assert.deepEqual(selectedCategories(c), ['todos', 'accounts'])
})

test('syncErrorCode recognises every backend code, anything else is null', () => {
  for (const code of SYNC_ERROR_CODES) assert.equal(syncErrorCode(code), code)
  assert.equal(syncErrorCode(' device_offline '), 'device_offline')
  assert.equal(syncErrorCode('relay closed'), null)
  assert.equal(syncErrorCode(new Error('wrong_password')), null)
  assert.equal(syncErrorCode(undefined), null)
})

test('every backend error code is translated in both locales', () => {
  for (const code of ['bad_request', 'bundle_corrupt', 'bundle_unsupported_version']) {
    assert.ok(SYNC_ERROR_CODES.includes(code), code)
  }
  for (const locale of ['en', 'vi']) {
    const url = new URL(`../../i18n/locales/${locale}/deviceSync.json`, import.meta.url)
    const errors = JSON.parse(readFileSync(url, 'utf8')).errors
    for (const code of SYNC_ERROR_CODES) assert.ok(errors[code], `${locale}: ${code}`)
  }
})

test('isDeviceGone only for offline / disconnected', () => {
  assert.ok(isDeviceGone('device_offline'))
  assert.ok(isDeviceGone('device_disconnected'))
  assert.ok(!isDeviceGone('timeout'))
  assert.ok(!isDeviceGone(null))
})

test('deviceLabel falls back to the device id when the alias is empty', () => {
  assert.equal(deviceLabel({ alias: 'mac-mini', deviceId: 'abcdef0123456789' }), 'mac-mini')
  assert.equal(deviceLabel({ alias: '  ', deviceId: 'abcdef0123456789' }), 'Devdy · abcdef01')
  assert.equal(deviceLabel({ alias: '', deviceId: 'abc' }), 'Devdy · abc')
})

test('progressPercent follows the phase', () => {
  assert.equal(progressPercent(null), 0)
  assert.equal(progressPercent({ phase: 'connecting', received: 0, total: 0 }), 0)
  assert.equal(progressPercent({ phase: 'downloading', received: 5, total: 0 }), 0)
  assert.equal(progressPercent({ phase: 'downloading', received: 1, total: 4 }), 25)
  assert.equal(progressPercent({ phase: 'downloading', received: 9, total: 4 }), 100)
  assert.equal(progressPercent({ phase: 'applying', received: 4, total: 4 }), 100)
  assert.equal(progressPercent({ phase: 'done', received: 0, total: 0 }), 100)
})

test('reportRows orders categories first, extras sorted, zero-filled', () => {
  const rows = reportRows({
    counts: {
      zeta: { created: 1 },
      accounts: { created: 1, updated: 0, unchanged: 2, deleted: 0, skipped: 3 },
      todos: { created: 2, updated: 1, unchanged: 0, deleted: 4, skipped: 0 },
      alpha: { updated: 5 },
    },
    warnings: [],
  })
  assert.deepEqual(rows.map(r => r.key), ['todos', 'accounts', 'alpha', 'zeta'])
  assert.deepEqual(rows[2].counts, { created: 0, updated: 5, unchanged: 0, deleted: 0, skipped: 0, kept: 0, resolvedA: 0, resolvedB: 0, partial: 0, failed: 0 })
})

test('reportTotals sums every row', () => {
  const total = reportTotals({
    counts: {
      todos: { created: 2, updated: 1, unchanged: 0, deleted: 4, skipped: 0 },
      notes: { created: 1, updated: 1, unchanged: 1, deleted: 0, skipped: 1, kept: 2, resolvedA: 1, resolvedB: 3 },
    },
    warnings: [],
  })
  assert.deepEqual(total, { created: 3, updated: 2, unchanged: 1, deleted: 4, skipped: 1, kept: 2, resolvedA: 1, resolvedB: 3, partial: 0, failed: 0 })
  assert.deepEqual(reportTotals({ counts: {}, warnings: [] }), { created: 0, updated: 0, unchanged: 0, deleted: 0, skipped: 0, kept: 0, resolvedA: 0, resolvedB: 0, partial: 0, failed: 0 })
})

test('groupWarnings: accounts to log in to sit right after problems', () => {
  const groups = groupWarnings([
    { code: 'project_folder_missing', params: { project: 'pms', path: '/x' } },
    { code: 'aws_profile_added', params: { profile: 'yahagi-admin', account: 'yahagi' } },
    { code: 'aws_profile_conflict', params: { profile: 'chemico-admin', section: 'sso-session chemico' } },
  ])
  assert.deepEqual(groups.map(g => [g.group, g.items.length]), [['problems', 1], ['login', 1], ['folders', 1]])
})

test('groupWarnings: problems first, then folders / links / left alone, repeats dropped', () => {
  const folder = (project) => ({ code: 'project_folder_missing', params: { project, path: `/x/${project}` } })
  const groups = groupWarnings([
    { code: 'changed_meanwhile', params: { section: 'notes', name: 'n' } },
    folder('pms'),
    { code: 'link_target_missing', params: { project: 'pms', kind: 'vpsServer', name: 'prod' } },
    folder('sora'),
    folder('pms'),
    { code: 'item_failed', params: { section: 'notes', name: 'n', error: 'e' } },
    'legacy text',
    'legacy text',
  ])
  assert.deepEqual(groups.map(g => [g.group, g.items.length]), [
    ['problems', 2], ['folders', 2], ['links', 1], ['leftAlone', 1],
  ])
  assert.deepEqual(groups[0].items[1], { code: 'other', params: { message: 'legacy text' } })
  assert.deepEqual(groups[1].items.map(w => w.params.project), ['pms', 'sora'])
  // Param order doesn't make a repeat look new.
  const same = groupWarnings([
    { code: 'other', params: { a: '1', b: '2' } },
    { code: 'other', params: { b: '2', a: '1' } },
  ])
  assert.equal(same[0].items.length, 1)
  assert.deepEqual(groupWarnings([]), [])
})

test('normalizeWarning fills missing params', () => {
  assert.deepEqual(normalizeWarning({ code: 'x' }), { code: 'x', params: {} })
  assert.deepEqual(normalizeWarning('m'), { code: 'other', params: { message: 'm' } })
})

test('deviceLabels tells devices with the same name apart', () => {
  const labels = deviceLabels([
    { deviceId: 'aaaaaaaa-1111', alias: 'macbook' },
    { deviceId: 'bbbbbbbb-2222', alias: 'macbook' },
    { deviceId: 'cccccccc-3333', alias: 'mac-mini' },
    { deviceId: 'dddddddd-4444', alias: '' },
  ])
  assert.deepEqual(labels, {
    'aaaaaaaa-1111': 'macbook · aaaaaaaa',
    'bbbbbbbb-2222': 'macbook · bbbbbbbb',
    'cccccccc-3333': 'mac-mini',
    'dddddddd-4444': 'Devdy · dddddddd',
  })
})

test('SYNC_GROUPS covers every category exactly once', () => {
  const all = SYNC_GROUPS.flatMap(g => g.items)
  assert.deepEqual([...all].sort(), [...SYNC_CATEGORY_KEYS].sort())
  assert.equal(new Set(all).size, all.length)
  for (const locale of ['en', 'vi']) {
    const url = new URL(`../../i18n/locales/${locale}/deviceSync.json`, import.meta.url)
    const groups = JSON.parse(readFileSync(url, 'utf8')).groups
    for (const g of SYNC_GROUPS) assert.ok(groups[g.key], `${locale}: groups.${g.key}`)
  }
})

test('groupState: all, none or mixed', () => {
  const c = defaultCategories()
  const items = ['settings', 'mcpServers', 'vpsServers', 'accounts']
  assert.equal(groupState(c, items), true)
  c.accounts = false
  assert.equal(groupState(c, items), 'mixed')
  for (const k of items) c[k] = false
  assert.equal(groupState(c, items), false)
})

test('compactReport keeps rows and columns where something happened', () => {
  const z = { created: 0, updated: 0, unchanged: 0, deleted: 0, skipped: 0, kept: 0, resolvedA: 0, resolvedB: 0, partial: 0, failed: 0 }
  const { rows, columns, hidden } = compactReport({
    counts: {
      todos: { ...z, created: 3, updated: 14, unchanged: 2, resolvedB: 1 },
      notes: { ...z, unchanged: 7 },
      projects: { ...z, updated: 2, skipped: 1, kept: 1 },
      secretNotes: { ...z },
    },
    warnings: [],
  })
  assert.deepEqual(rows.map(r => r.key), ['todos', 'projects'])
  assert.deepEqual(columns, ['created', 'updated', 'kept', 'skipped', 'resolvedB'])
  assert.equal(hidden, 2)
  assert.deepEqual(compactReport({ counts: {}, warnings: [] }), { rows: [], columns: [], hidden: 0 })
})

test('needsRelogin only when a Claude / AWS / Azure account came in', () => {
  const z = { created: 0, updated: 0, unchanged: 0, deleted: 0, skipped: 0, kept: 0, resolvedA: 0, resolvedB: 0, partial: 0, failed: 0 }
  assert.equal(needsRelogin({ counts: { githubAccounts: { ...z, created: 1 } }, warnings: [] }), false)
  assert.equal(needsRelogin({ counts: { claudeAccounts: { ...z, unchanged: 2 } }, warnings: [] }), false)
  assert.equal(needsRelogin({ counts: { awsAccounts: { ...z, updated: 1 } }, warnings: [] }), true)
  assert.equal(needsRelogin({ counts: { azureAccounts: { resolvedA: 1 } }, warnings: [] }), true)
  assert.equal(needsRelogin({ counts: { cloudflareAccounts: { ...z, created: 1 } }, warnings: [] }), true)
})

test('syncDay buckets a time relative to now', () => {
  const now = new Date(2026, 10, 4, 10, 0)
  assert.equal(syncDay(new Date(2026, 10, 4, 0, 5).toISOString(), now), 'today')
  assert.equal(syncDay(new Date(2026, 10, 3, 14, 32).toISOString(), now), 'yesterday')
  assert.equal(syncDay(new Date(2026, 10, 2, 23, 59).toISOString(), now), 'earlier')
  assert.equal(syncDay('not a date', now), null)
})

test('loginFor maps each signed-out account to its login command', () => {
  assert.deepEqual(loginFor({ code: 'aws_profile_added', params: { profile: 'p', account: 'a', url: 'u' } }),
    { key: 'aws:p', command: 'aws_sso_login_profile', args: { profileName: 'p' } })
  assert.deepEqual(loginFor({ code: 'azure_login_needed', params: { account: 'Prod', id: 'z1' } }),
    { key: 'azure:z1', command: 'azure_login', args: { id: 'z1' } })
  assert.deepEqual(loginFor({ code: 'claude_login_needed', params: { account: 'Work', id: 'c1' } }),
    { key: 'claude:c1', command: 'login_claude_account', args: { id: 'c1' } })
  assert.deepEqual(loginFor({ code: 'cloudflare_login_needed', params: { account: 'Edge', id: 'f1' } }),
    { key: 'cloudflare:f1', command: 'cloudflare_login', args: { id: 'f1', scopePreset: 'read' } })
  // Always the narrowest preset: the report carries no scope.
  assert.deepEqual(loginFor({ code: 'cloudflare_login_needed', params: { account: 'Edge', id: 'f1', preset: 'full' } }).args,
    { id: 'f1', scopePreset: 'read' })
  assert.equal(loginFor({ code: 'cloudflare_login_needed', params: { account: 'Edge' } }), null)
  assert.equal(loginFor({ code: 'claude_login_needed', params: { account: 'Work' } }), null)
  assert.equal(loginFor({ code: 'item_failed', params: {} }), null)
  const groups = groupWarnings([
    { code: 'claude_login_needed', params: { account: 'Work', id: 'c1' } },
    { code: 'azure_login_needed', params: { account: 'Prod', id: 'z1' } },
    { code: 'cloudflare_login_needed', params: { account: 'Edge', id: 'f1' } },
  ])
  assert.deepEqual(groups.map(g => [g.group, g.items.length]), [['login', 3]])
})

test('groupWarnings: access-key AWS profiles are listed as set up, without a login', () => {
  const w = { code: 'aws_keys_added', params: { profile: 'malme', account: 'malme' } }
  const groups = groupWarnings([{ code: 'aws_profile_added', params: { profile: 'p', account: 'a', url: 'u' } }, w])
  assert.deepEqual(groups.map(g => [g.group, g.items.length]), [['login', 1], ['ready', 1]])
  assert.equal(loginFor(w), null)
})

const conflict = (id, category, suggested, extra = {}) => ({
  id, kind: id.split('/')[0], category, key: id.split('/')[1], label: id, reason: 'both_changed',
  a: { fields: {} }, b: { fields: {} }, changed: [], suggested, secret: false, secretDiffers: false, ...extra,
})

test('choices start on the suggested side and switch per category', () => {
  const list = [conflict('notes/n1', 'notes', 'a'), conflict('notes/n2', 'notes', 'b'), conflict('todos/t1', 'todos', 'b')]
  const start = initialChoices(list)
  assert.deepEqual(start, { 'notes/n1': 'a', 'notes/n2': 'b', 'todos/t1': 'b' })
  assert.deepEqual(choiceCounts(start, list), { a: 1, b: 2 })
  const allA = chooseCategory(start, list, 'notes', 'a')
  assert.deepEqual(allA, { 'notes/n1': 'a', 'notes/n2': 'a', 'todos/t1': 'b' })
  // The input is not mutated.
  assert.equal(start['notes/n2'], 'b')
  // No choice = the suggested side.
  assert.deepEqual(choiceCounts({}, list), { a: 1, b: 2 })
})

test('a conflict without a suggestion defaults to the other machine, an explicit choice is kept', () => {
  // An older Host may send no suggestion: the source's copy (a pull makes this machine like it).
  const bare = { ...conflict('settings/theme', 'settings', 'a'), suggested: undefined }
  assert.equal(defaultSide(bare), 'a')
  assert.equal(defaultSide(conflict('notes/n', 'notes', 'b')), 'b')
  assert.deepEqual(initialChoices([bare]), { 'settings/theme': 'a' })
  assert.deepEqual(choiceCounts({}, [bare]), { a: 1, b: 0 })
  // The user's pick survives a re-analysis; a new conflict starts on its default.
  assert.deepEqual(carryChoices({ 'settings/theme': 'b' }, [bare, conflict('notes/n', 'notes', 'a')]), { 'settings/theme': 'b', 'notes/n': 'a' })
  assert.deepEqual(choiceCounts({ 'settings/theme': 'b' }, [bare]), { a: 0, b: 1 })
})

test('conflictsByCategory follows the dialog order', () => {
  const groups = conflictsByCategory([
    conflict('settings/theme', 'settings', 'a'), conflict('todos/t', 'todos', 'a'),
    conflict('x/y', 'zzz', 'a'), conflict('notes/n', 'notes', 'a'), conflict('todos/u', 'todos', 'a'),
  ])
  assert.deepEqual(groups.map(g => [g.category, g.items.length]), [['todos', 2], ['notes', 1], ['settings', 1], ['zzz', 1]])
  assert.deepEqual(conflictsByCategory([]), [])
})

test('conflictFields lists changed fields first, missing sides included', () => {
  const c = { a: { fields: { title: 'T', content: 'x', done: 'false' } }, b: null, changed: ['content', 'title', 'gone'] }
  assert.deepEqual(conflictFields(c), { changed: ['content', 'title'], same: ['done'] })
  assert.deepEqual(conflictFields({ a: null, b: null, changed: [] }), { changed: [], same: [] })
})

test('isTextField: content fields and long or multi-line values', () => {
  assert.ok(isTextField('content'))
  assert.ok(isTextField('SKILL.md'))
  assert.ok(isTextField('description', 'a\nb', 'a'))
  assert.ok(!isTextField('title', 'Short', 'Shorter'))
})

test('lineDiff marks lines only on one side', () => {
  assert.deepEqual(lineDiff('a\nb\nc', 'a\nB\nc'), [
    { op: 'same', text: 'a' }, { op: 'del', text: 'b' }, { op: 'add', text: 'B' }, { op: 'same', text: 'c' },
  ])
  assert.deepEqual(lineDiff('', 'x'), [{ op: 'add', text: 'x' }])
  assert.deepEqual(lineDiff('x', ''), [{ op: 'del', text: 'x' }])
  assert.deepEqual(lineDiff('same', 'same'), [{ op: 'same', text: 'same' }])
  // Insertions in the middle keep the common lines.
  const d = lineDiff('1\n2\n3\n4', '1\n2\nnew\n3\n4')
  assert.deepEqual(d.filter(l => l.op !== 'same'), [{ op: 'add', text: 'new' }])
  assert.equal(d.filter(l => l.op === 'same').length, 4)
  // Huge inputs still come back whole (plain replace).
  const big = Array.from({ length: 600 }, (_, i) => `a${i}`).join('\n')
  const other = Array.from({ length: 600 }, (_, i) => `b${i}`).join('\n')
  const huge = lineDiff(big, other)
  assert.equal(huge.filter(l => l.op === 'del').length, 600)
  assert.equal(huge.filter(l => l.op === 'add').length, 600)
})

test('planTotals sums the planned actions', () => {
  const t = planTotals({ categories: [
    { category: 'todos', create: 1, take: 2, delete: 0, keep: 1, unchanged: 5, stayDeleted: 0, conflicts: 2 },
    { category: 'notes', create: 0, take: 1, delete: 1, keep: 0, unchanged: 1, stayDeleted: 1, conflicts: 0 },
  ] })
  assert.deepEqual(t, { create: 1, take: 3, delete: 1, keep: 1, stayDeleted: 1, conflicts: 2, unchanged: 6 })
})

test('canUndo: only entries not undone yet that changed something', () => {
  assert.ok(canUndo({ undoneAt: null, items: 3 }))
  assert.ok(!canUndo({ undoneAt: '2026-12-07T10:00:00Z', items: 3 }))
  assert.ok(!canUndo({ items: 0 }))
})

test('progressPercent: analysing is past the download', () => {
  assert.equal(progressPercent({ phase: 'analyzing', received: 5, total: 10 }), 100)
})

test('impactGroups groups names by kind, sorted and unique', () => {
  assert.deepEqual(impactGroups([
    { kind: 'project', name: 'shop' }, { kind: 'ruleGroup', name: 'Common' }, { kind: 'project', name: 'pms' },
    { kind: 'project', name: 'shop' },
  ]), [{ kind: 'project', names: ['pms', 'shop'] }, { kind: 'ruleGroup', names: ['Common'] }])
  assert.deepEqual(impactGroups(undefined), [])
})

test('compactReport shows partial and failed columns', () => {
  const z = { created: 0, updated: 0, unchanged: 0, deleted: 0, skipped: 0, kept: 0, resolvedA: 0, resolvedB: 0, partial: 0, failed: 0 }
  const { columns } = compactReport({ counts: { notes: { ...z, partial: 1 }, todos: { ...z, failed: 2 } }, warnings: [] })
  assert.deepEqual(columns, ['partial', 'failed'])
})

// ---- Project matching ----

const pm = (sourceKey, status, extra = {}) => ({
  sourceKey, sourceName: sourceKey, repoKeys: [], status, candidates: [], remembered: false, items: 0, ...extra,
})

test('only real ambiguity forces the review step; unmatched projects are listed when relevant', () => {
  const base = { conflicts: [], categories: [{ category: 'notes' }] }
  assert.equal(needsReview({ ...base, projects: [pm('a', 'repo', { id: 'l1' }), pm('b', 'unmatched', { items: 3 })] }), false)
  assert.equal(needsReview({ ...base, projects: [pm('a', 'ambiguous')] }), true)
  assert.equal(needsReview({ ...base, projects: [pm('a', 'nameConflict')] }), true)
  assert.equal(needsReview({ ...base, projects: undefined }), false)
  assert.equal(needsReview({ ...base, conflicts: [{ id: 'x' }] }), true)
  const g = projectGroups({
    ...base,
    projects: [pm('a', 'unmatched'), pm('b', 'unmatched', { items: 2 }), pm('c', 'skipped'), pm('d', 'duplicate')],
  })
  assert.deepEqual(g.ask.map(m => m.sourceKey), ['b', 'd'])
  assert.deepEqual(g.matched.map(m => m.sourceKey), ['c'])
  // With Projects synced, an unmatched project is listed even without items.
  const withProjects = projectGroups({ categories: [{ category: 'projects' }], projects: [pm('a', 'unmatched')] })
  assert.deepEqual(withProjects.ask.map(m => m.sourceKey), ['a'])
  assert.equal(projectNeedsChoice(pm('a', 'mapped')), false)
})

test('project selects put candidates first and default to the matched project or skip', () => {
  const locals = [{ id: 'l1', name: 'alpha' }, { id: 'l2', name: 'beta' }, { id: 'l3', name: 'gamma' }]
  const opts = projectChoiceOptions(pm('a', 'ambiguous', { candidates: [{ id: 'l3', name: 'gamma' }] }), locals, 'Skip')
  assert.deepEqual(opts.map(o => o.value), [PROJECT_SKIP, 'l3', 'l1', 'l2'])
  assert.equal(opts[0].label, 'Skip')
  assert.equal(projectChoiceValue(pm('a', 'repo', { id: 'l2' })), 'l2')
  assert.equal(projectChoiceValue(pm('a', 'nameConflict', { id: undefined })), PROJECT_SKIP)
  assert.equal(projectChoiceValue(pm('a', 'skipped')), PROJECT_SKIP)
})

test('a project the sync creates is listed without forcing the review, and can be chosen', () => {
  const base = { conflicts: [], categories: [{ category: 'projects' }] }
  const plan = { ...base, projects: [pm('a', 'create', { canCreate: true }), pm('b', 'repo', { id: 'l1' })] }
  assert.equal(needsReview(plan), false)
  assert.deepEqual(projectGroups(plan).ask.map(m => m.sourceKey), ['a'])
  assert.equal(projectChoiceValue(pm('a', 'create')), PROJECT_CREATE)
  const locals = [{ id: 'l1', name: 'alpha' }]
  const opts = projectChoiceOptions(pm('a', 'nameConflict', { canCreate: true, candidates: [{ id: 'l1', name: 'alpha' }] }), locals, 'Skip', 'Create')
  assert.deepEqual(opts.map(o => o.value), [PROJECT_SKIP, PROJECT_CREATE, 'l1'])
  // Nothing to create from a bare reference (Projects not sent).
  assert.deepEqual(projectChoiceOptions(pm('a', 'unmatched'), locals, 'Skip', 'Create').map(o => o.value), [PROJECT_SKIP, 'l1'])
})

test('conflict choices survive a re-analysis for ids still in conflict', () => {
  const conflicts = [{ id: 'notes/n1', suggested: 'b' }, { id: 'notes/n2', suggested: 'a' }]
  assert.deepEqual(carryChoices({ 'notes/n1': 'a', 'notes/gone': 'a' }, conflicts), { 'notes/n1': 'a', 'notes/n2': 'a' })
})

test('apply asks before leaving ambiguous projects unresolved, not for plain unmatched ones', () => {
  const projects = [pm('a', 'ambiguous'), pm('b', 'unmatched', { items: 2 }), pm('c', 'nameConflict'), pm('d', 'repo', { id: 'l1' }), pm('e', 'duplicate')]
  assert.deepEqual(unresolvedProjects({ projects }).map(m => m.sourceKey), ['a', 'c', 'e'])
  assert.deepEqual(unresolvedProjects({ projects: undefined }), [])
})

test('carrying personal SSH keys is on unless the machine turned it off', () => {
  assert.equal(carrySshKeysFrom(undefined), true)
  assert.equal(carrySshKeysFrom({}), true)
  assert.equal(carrySshKeysFrom({ device_sync_carry_ssh_keys: 'true' }), true)
  assert.equal(carrySshKeysFrom({ device_sync_carry_ssh_keys: 'false' }), false)
})

test('an impact kind without a label reads as words', () => {
  assert.equal(impactKindWords('deployPlaybooks'), 'deploy playbooks')
  assert.equal(impactKindWords('radar_snapshots'), 'radar snapshots')
})
