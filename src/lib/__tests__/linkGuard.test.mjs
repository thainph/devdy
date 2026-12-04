// Unit tests for lib/remoteDesktop/linkGuard.ts (links the web layout lets the
// browser follow by itself, and what openExternal opens).
// Run: node --test src/lib/__tests__/linkGuard.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { browserMayFollow, isOpenableExternal } from '../remoteDesktop/linkGuard.ts'

test('browserMayFollow: https, mailto and same-origin relative links', () => {
  for (const href of ['https://example.com/x', 'HTTPS://example.com', 'mailto:a@b.c', 'src/main.ts', 'src/main.ts:12', '#L3', '?q=1', '/abs', '', null])
    assert.equal(browserMayFollow(href), true, String(href))
})

test('browserMayFollow: every other scheme is held back', () => {
  for (const href of ['http://example.com', 'javascript:alert(1)', ' JavaScript:alert(1)', 'data:text/html,x', 'file:///etc/passwd', 'vscode://file/x', 'ms-settings:', 'x-devdy:run', '//evil.example/x'])
    assert.equal(browserMayFollow(href), false, href)
})

test('isOpenableExternal: https and mailto only', () => {
  assert.equal(isOpenableExternal('https://example.com'), true)
  assert.equal(isOpenableExternal('mailto:a@b.c'), true)
  for (const url of ['http://example.com', 'javascript:x', 'vscode://x', '', null, undefined]) assert.equal(isOpenableExternal(url), false, String(url))
})
