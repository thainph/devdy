// Unit tests for lib/itemLinkTarget.ts (links in a web note / todo body).
// Run: node --test src/lib/__tests__/itemLinkTarget.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { itemLinkTarget } from '../itemLinkTarget.ts'

test('URLs open outside', () => {
  assert.deepEqual(itemLinkTarget('https://example.com/a'), { kind: 'external', url: 'https://example.com/a' })
  assert.deepEqual(itemLinkTarget('mailto:a@b.c'), { kind: 'external', url: 'mailto:a@b.c' })
})

test('relative paths are project files, without fragment / query, decoded', () => {
  assert.deepEqual(itemLinkTarget('docs/spec.md'), { kind: 'file', path: 'docs/spec.md' })
  assert.deepEqual(itemLinkTarget('./src/a%20b.ts#L12'), { kind: 'file', path: 'src/a b.ts' })
  assert.deepEqual(itemLinkTarget('README.md?plain=1'), { kind: 'file', path: 'README.md' })
  assert.deepEqual(itemLinkTarget('bad%zz.md'), { kind: 'file', path: 'bad%zz.md' })
})

test('nothing to open: blank, bare anchors, other schemes', () => {
  for (const href of ['', '   ', null, undefined, '#top', 'javascript:alert(1)', 'data:text/html,x', 'file:///etc/passwd', 'vscode://x']) {
    assert.equal(itemLinkTarget(href), null, String(href))
  }
})
