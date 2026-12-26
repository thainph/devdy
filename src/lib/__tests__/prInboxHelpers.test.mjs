// Unit tests for lib/prInboxHelpers.ts (labels, filter chips, collapsed groups,
// keyboard rows, todo prefill). Run: node --test src/lib/__tests__/prInboxHelpers.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  FILTER_TITLE_KEYS,
  activeFilterChips,
  filterOptionLabel,
  isPrGroupCollapsed,
  prGroupLabel,
  prTodoPrefill,
  visiblePrRows,
} from '../prInboxHelpers.ts'
import { UNMAPPED_PROJECT_VALUE } from '../prInboxFilters.ts'

// Echoes the key and its params so the assertions see what was asked for.
const t = (key, params) => (params ? `${key}${JSON.stringify(params)}` : key)

const group = (over = {}) => ({
  key: 'project:p1', kind: 'normal', label: 'Proj', avatarUrl: null, items: [], unreviewedCount: 0, ...over,
})

test('filterOptionLabel translates statuses and the unmapped project only', () => {
  assert.equal(filterOptionLabel('statuses', { value: 'running', label: '', count: 1 }, t), 'prInbox.status.running')
  assert.equal(filterOptionLabel('projects', { value: UNMAPPED_PROJECT_VALUE, label: '', count: 1 }, t), 'prInbox.notInDevdyGroup')
  assert.equal(filterOptionLabel('projects', { value: 'p1', label: 'Proj', count: 1 }, t), 'Proj')
  assert.equal(filterOptionLabel('authors', { value: 'alice', label: 'alice', count: 2 }, t), 'alice')
})

test('activeFilterChips lists every applied value in dimension order', () => {
  const active = { projects: ['p1'], authors: [], accounts: ['gone'], statuses: ['reviewed'] }
  const options = {
    projects: [{ value: 'p1', label: 'Proj', count: 1 }],
    authors: [],
    accounts: [],
    statuses: [{ value: 'reviewed', label: '', count: 1 }],
  }
  assert.deepEqual(activeFilterChips(active, options, t), [
    { key: 'projects:p1', dimension: 'projects', value: 'p1', title: FILTER_TITLE_KEYS.projects, label: 'Proj' },
    // An option no longer offered falls back to its raw value.
    { key: 'accounts:gone', dimension: 'accounts', value: 'gone', title: FILTER_TITLE_KEYS.accounts, label: 'gone' },
    { key: 'statuses:reviewed', dimension: 'statuses', value: 'reviewed', title: FILTER_TITLE_KEYS.statuses, label: 'prInbox.status.reviewed' },
  ])
})

test('isPrGroupCollapsed: a saved choice wins over the default', () => {
  const g = group()
  assert.equal(isPrGroupCollapsed({ [g.key]: true }, g), true)
  assert.equal(isPrGroupCollapsed({ [g.key]: false }, g), false)
  assert.equal(typeof isPrGroupCollapsed({}, g), 'boolean')
})

test('prGroupLabel: special kinds translated, blank label falls back', () => {
  assert.equal(prGroupLabel(group({ kind: 'unmapped', label: '' }), t), 'prInbox.notInDevdyGroup')
  assert.equal(prGroupLabel(group({ kind: 'bots', label: '' }), t), 'prInbox.botsGroup')
  assert.equal(prGroupLabel(group({ label: '' }), t), 'prInbox.unknownGroup')
  assert.equal(prGroupLabel(group(), t), 'Proj')
})

test('visiblePrRows skips collapsed groups but never the headerless one', () => {
  const a = { owner: 'o', repo: 'r', number: 1 }
  const b = { owner: 'o', repo: 'r', number: 2 }
  const groups = [
    group({ key: 'g1', items: [a] }),
    group({ key: 'g2', items: [b] }),
    group({ key: 'all', kind: 'all', items: [a, b] }),
  ]
  const rows = visiblePrRows(groups, g => g.key !== 'g1', (g, i) => `${g.key}:${i.number}`)
  assert.deepEqual([...rows.keys()], ['g1:1', 'all:1', 'all:2'])
  assert.equal(rows.get('all:2'), b)
})

test('prTodoPrefill builds the todo from the PR', () => {
  const item = { title: 'Fix it', number: 7, project_id: 'p1', html_url: 'https://x/pr/7' }
  assert.deepEqual(prTodoPrefill(item, t), {
    text: 'focus.capture.reviewPr{"title":"Fix it","number":7}',
    projectId: 'p1',
    sourceUrl: 'https://x/pr/7',
  })
})
