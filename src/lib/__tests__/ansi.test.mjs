import { test } from 'node:test'
import assert from 'node:assert/strict'
import { parseAnsi, parseAnsiLines, stripAnsi, hasAnsi } from '../ansi.ts'
test('parses colors, attributes, resets, inverse and strips controls', () => {
  const rows = parseAnsi('\x1b[1;2;3;4;31mred\x1b[22;23;24;39mplain\x1b[38;5;196;48;2;1;2;3;7mx\x1b[27m')
  assert.equal(rows[0].style.fgIndex, 1); assert.equal(rows[0].style.bold, true); assert.deepEqual(rows[1].style, {})
  assert.equal(rows[2].style.bgIndex, 196); assert.equal(rows[2].style.fg, 'rgb(1, 2, 3)')
  assert.equal(stripAnsi('a\x1b]0;title\x07b\x1b[2Kc'), 'abc'); assert.equal(hasAnsi('\x1b[31m'), true)
})
test('preserves state across lines', () => { const lines = parseAnsiLines(['\x1b[94mx', 'y\x1b[0mz']); assert.equal(lines[1][0].style.fgIndex, 12); assert.deepEqual(lines[1][1].style, {}) })
