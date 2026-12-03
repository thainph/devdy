// Unit tests for lib/markdownTasks.ts (read-only checklists in rendered Markdown).
// Run: node --test src/lib/__tests__/markdownTasks.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { isOpenableLink, withImagesAsLinks, withTaskBoxes } from '../markdownTasks.ts'

test('withTaskBoxes: open and ticked items become disabled boxes', () => {
  assert.equal(
    withTaskBoxes('<ul>\n<li>[ ] build</li>\n<li>[x] ship</li>\n<li>plain</li>\n</ul>'),
    '<ul>\n<li class="md-task"><input type="checkbox" disabled aria-hidden="true"> build</li>\n' +
      '<li class="md-task"><input type="checkbox" disabled checked aria-hidden="true"> ship</li>\n<li>plain</li>\n</ul>',
  )
})

test('withTaskBoxes: loose lists (<li><p>) and text that only looks like one', () => {
  assert.equal(
    withTaskBoxes('<li><p>[X] done</p></li>'),
    '<li class="md-task"><p><input type="checkbox" disabled checked aria-hidden="true"> done</p></li>',
  )
  assert.equal(withTaskBoxes('<p>[ ] not a list</p>'), '<p>[ ] not a list</p>')
})

test('withImagesAsLinks: images turn into links, nothing is loaded', () => {
  assert.equal(
    withImagesAsLinks('<p><img src="https://x.test/i.png" alt="a &quot;q&quot;" title="T"> <img src="http://y.test/p.png" alt=""></p>'),
    '<p><a href="https://x.test/i.png">a &quot;q&quot;</a> <a href="http://y.test/p.png">http://y.test/p.png</a></p>',
  )
  // Any other <img> shape is dropped rather than rendered.
  assert.equal(withImagesAsLinks('<p>x<img alt="" src="https://z.test/a.png">y</p>'), '<p>xy</p>')
})

test('isOpenableLink: https only', () => {
  assert.equal(isOpenableLink('https://example.com/a'), true)
  assert.equal(isOpenableLink('HTTPS://example.com'), true)
  assert.equal(isOpenableLink('http://example.com'), false)
  assert.equal(isOpenableLink('javascript:alert(1)'), false)
  assert.equal(isOpenableLink('/relative'), false)
  assert.equal(isOpenableLink(null), false)
})
