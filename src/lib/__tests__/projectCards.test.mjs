// Unit tests for lib/projectCards.ts and lib/remoteDesktop/projectLinks.ts (the
// Projects page's cards, desktop + Remote Control web layout).
// Run: node --test src/lib/__tests__/projectCards.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { buildProjectChips, MAX_SERVER_CHIPS, searchProjects, serverChipTitle } from '../projectCards.ts'
import { chipInputFromLinks, parseProjectLinks } from '../remoteDesktop/projectLinks.ts'

test('chips follow the desktop order with +N for other enabled accounts', () => {
  const chips = buildProjectChips(
    {
      github: { label: 'work', count: 3 },
      gitlab: { label: null, count: 1 },
      servers: [{ key: 's1', label: 'prod', status: 'online', title: 'staging · online' }],
      aws: { label: 'aws-dev', count: 1, title: 'aws-dev · ap-1' },
      azure: { label: 'az', count: 2 },
      cloudflare: { label: 'edge', count: 3, title: 'edge · Acme' },
    },
    'Unknown',
  )
  assert.deepEqual(
    chips.map((c) => [c.kind, c.tone, c.label, c.extra]),
    [
      ['github', 'info', 'work', 2],
      ['gitlab', 'warning', 'Unknown', 0],
      ['server', 'success', 'prod', 0],
      ['aws', 'primary', 'aws-dev', 0],
      ['azure', 'primary', 'az', 1],
      ['cloudflare', 'primary', 'edge', 2],
    ],
  )
  assert.equal(chips[2].title, 'staging · online')
  assert.equal(chips[3].title, 'aws-dev · ap-1')
})

test('no linked account or server: no chips', () => {
  assert.deepEqual(buildProjectChips({}, 'Unknown'), [])
  assert.deepEqual(buildProjectChips({ github: null, servers: [] }, 'Unknown'), [])
})

test('servers past the cap fold into one neutral +N chip', () => {
  const servers = ['a', 'b', 'c', 'd'].map((label, i) => ({
    key: label,
    label,
    status: i === 0 ? 'offline' : i === 1 ? 'weird' : 'online',
  }))
  const chips = buildProjectChips({ servers }, 'Unknown')
  assert.equal(MAX_SERVER_CHIPS, 2)
  assert.deepEqual(
    chips.map((c) => [c.kind, c.tone]),
    [
      ['server', 'error'],
      ['server', 'neutral'],
      ['server-overflow', 'neutral'],
    ],
  )
  const more = chips[2]
  assert.equal(more.kind, 'server-overflow')
  assert.equal(more.count, 2)
  assert.equal(more.title, 'c\nd')
})

test('server chip title never needs the address', () => {
  assert.equal(serverChipTitle('staging', 'online'), 'staging · online')
  assert.equal(serverChipTitle('production', null), 'production')
  assert.equal(serverChipTitle(null, null), '')
})

test('search folds accents and case and keeps the store index', () => {
  const projects = [{ name: 'Đà Nẵng app' }, { name: 'website' }, { name: 'DEMO' }]
  assert.deepEqual(
    searchProjects(projects, ' da nang ').map((r) => r.index),
    [0],
  )
  assert.deepEqual(
    searchProjects(projects, 'e').map((r) => r.index),
    [1, 2],
  )
  assert.equal(searchProjects(projects, '   ').length, 3)
})

test('wire links are narrowed to known fields', () => {
  assert.equal(parseProjectLinks(null), undefined)
  assert.equal(parseProjectLinks([]), undefined)
  assert.deepEqual(
    parseProjectLinks({
      // An account id (were a Host to send one) is never kept.
      github: { id: 'g1', label: 'work', count: 2, username: 'leak' },
      gitlab: { count: 'x' },
      azure: { label: 'az', count: 1 },
      cloudflare: { id: 'f1', label: 'edge', count: 2 },
      aws: { label: 'aws-dev', count: 1.7 },
      servers: [
        { id: 'v1', label: 'prod', role: 'staging', status: 'online', host: 'leak' },
        { id: 'v2', label: 'box' },
      ],
      extra: true,
    }),
    {
      github: { label: 'work', count: 2 },
      aws: { label: 'aws-dev', count: 1 },
      azure: { label: 'az', count: 1 },
      cloudflare: { label: 'edge', count: 2 },
      servers: [{ id: 'v1', label: 'prod', role: 'staging', status: 'online' }],
    },
  )
})

test('wire links map to the same chips the desktop builds', () => {
  const input = chipInputFromLinks({
    github: { label: 'work', count: 2 },
    gitlab: { count: 1 },
    aws: { count: 1 },
    azure: { label: 'az', count: 1 },
    cloudflare: { label: 'edge', count: 1 },
    servers: [{ id: 'v1', label: 'prod', role: 'staging', status: 'online' }],
  })
  const chips = buildProjectChips(input, 'Unknown')
  assert.deepEqual(
    chips.map((c) => [c.kind, c.label, c.title]),
    [
      ['github', 'work', undefined],
      ['gitlab', 'Unknown', undefined],
      ['server', 'prod', 'staging · online'],
      // AWS without a label is dropped, like a missing account on the desktop.
      ['azure', 'az', 'az'],
      ['cloudflare', 'edge', 'edge'],
    ],
  )
  assert.deepEqual(chipInputFromLinks(undefined), {})
})
