// Unit tests for lib/markdownTasks.ts (read-only checklists in rendered Markdown).
// Run: node --test src/lib/__tests__/markdownTasks.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { withTaskBoxes } from '../markdownTasks.ts'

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
