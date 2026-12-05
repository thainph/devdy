// Unit tests for lib/sidebarLayout.ts (the app sidebar's rows, desktop and web).
// Run: node --test src/lib/__tests__/sidebarLayout.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { navPathActive, REMOTE_HIDDEN_ROUTES, remoteHiddenRoutes, sidebarSlots } from '../sidebarLayout.ts'

// lib/navigation's NAV_ROUTES, paths and groups only.
const ROUTES = [
  ['/dashboard', 'work'],
  ['/projects', 'work'],
  ['/pr-inbox', 'work'],
  ['/github-mentions', 'work'],
  ['/calendar', 'work'],
  ['/radar', 'work'],
  ['/skills', 'config'],
  ['/rules', 'config'],
  ['/mcp', 'config'],
  ['/servers', 'config'],
  ['/stats', 'app'],
  ['/processes', 'app'],
  ['/settings', 'app'],
  ['/about', 'app'],
].map(([path, group]) => ({ path, group }))

const flat = (slots) => slots.map((s) => (s.kind === 'divider' ? '-' : s.kind === 'route' ? s.route.path : s.path))

test('desktop: every row, lists before the config divider', () => {
  assert.deepEqual(flat(sidebarSlots(ROUTES)), [
    '/dashboard', '/projects', '/pr-inbox', '/github-mentions', '/calendar', '/radar',
    '/todos', '/notes', '/secret-notes', '/slack',
    '-', '/skills', '/rules', '/mcp', '/servers',
    '-', '/stats', '/processes', '/settings', '/about',
  ])
})

test('web: hidden rows go, and so does the divider they leave behind', () => {
  assert.deepEqual(flat(sidebarSlots(ROUTES, remoteHiddenRoutes([]))), [
    '/dashboard', '/projects', '/pr-inbox', '/github-mentions', '/radar',
    '/todos', '/notes', '/slack',
    '-', '/processes', '/settings', '/about',
  ])
})

test('web: Skills and Rules show only for a Host that serves them', () => {
  assert.deepEqual(flat(sidebarSlots(ROUTES, remoteHiddenRoutes(['data', 'skills_rules']))), [
    '/dashboard', '/projects', '/pr-inbox', '/github-mentions', '/radar',
    '/todos', '/notes', '/slack',
    '-', '/skills', '/rules',
    '-', '/processes', '/settings', '/about',
  ])
  assert.ok(remoteHiddenRoutes(null).has('/skills'), 'not known yet: hidden')
  for (const p of REMOTE_HIDDEN_ROUTES) assert.ok(remoteHiddenRoutes(['skills_rules']).has(p))
})

test('no divider at either end', () => {
  const hidden = new Set(['/dashboard', '/projects', '/pr-inbox', '/github-mentions', '/calendar', '/radar', '/todos', '/notes', '/secret-notes', '/slack'])
  const slots = flat(sidebarSlots(ROUTES, hidden))
  assert.notEqual(slots[0], '-')
  assert.notEqual(slots.at(-1), '-')
  assert.ok(!slots.some((s, i) => s === '-' && slots[i + 1] === '-'))
})

test('active rows: exact for surfaces, prefix for pages', () => {
  assert.equal(navPathActive('/projects', '/projects/p1/runs/r1', true), true)
  assert.equal(navPathActive('/projects', '/projects/p1/runs/r1'), false)
  assert.equal(navPathActive('/slack', '/slack'), true)
  assert.equal(navPathActive('/slack', null), false)
})
