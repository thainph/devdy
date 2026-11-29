import { test } from 'node:test'
import assert from 'node:assert/strict'
import { ANSI_PALETTE, createAnsiParser, hasAnsi, parseAnsi, parseAnsiLines, stripAnsi } from '../ansi.ts'

test('maps standard and bright foreground and background colors', () => {
  for (let i = 0; i < 16; i++) {
    const fg = i < 8 ? 30 + i : 90 + i - 8
    const bg = i < 8 ? 40 + i : 100 + i - 8
    const style = parseAnsi(`\x1b[${fg};${bg}mx`)[0].style
    assert.equal(style.fgIndex, i)
    assert.equal(style.bgIndex, i)
    assert.equal(style.fg, ANSI_PALETTE[i])
    assert.equal(style.bg, ANSI_PALETTE[i])
  }
})

test('maps 256-color and truecolor foreground and background', () => {
  const segments = parseAnsi('\x1b[38;5;196;48;5;244ma\x1b[38;2;1;2;3;48;2;4;5;6mb')
  assert.equal(segments[0].style.fgIndex, 196)
  assert.equal(segments[0].style.bgIndex, 244)
  assert.equal(segments[0].style.fg, 'rgb(255, 0, 0)')
  assert.equal(segments[1].style.fg, 'rgb(1, 2, 3)')
  assert.equal(segments[1].style.bg, 'rgb(4, 5, 6)')
  assert.equal(segments[1].style.fgIndex, undefined)
})

test('applies all attributes and inverse', () => {
  const style = parseAnsi('\x1b[1;2;3;4;31;44;7mx')[0].style
  assert.equal(style.bold, true)
  assert.equal(style.dim, true)
  assert.equal(style.italic, true)
  assert.equal(style.underline, true)
  assert.equal(style.fgIndex, 4)
  assert.equal(style.bgIndex, 1)
})

test('handles individual reset codes and full reset', () => {
  const rows = parseAnsi('\x1b[1;2;3;4;31;44;7ma\x1b[22mb\x1b[23mc\x1b[24md\x1b[27me\x1b[39mf\x1b[49mg\x1b[1mh\x1b[0mi')
  assert.equal(rows[1].style.bold, undefined)
  assert.equal(rows[1].style.dim, undefined)
  assert.equal(rows[2].style.italic, undefined)
  assert.equal(rows[3].style.underline, undefined)
  assert.equal(rows[4].style.fgIndex, 1)
  assert.equal(rows[5].style.fg, undefined)
  assert.equal(rows[6].style.bg, undefined)
  assert.deepEqual(rows[8].style, {})
})

test('strips CSI and OSC controls including both OSC terminators', () => {
  const input = 'a\x1b[2Kb\x1b]0;title\x07c\x1b]8;;url\x1b\\d\x1b[31me'
  assert.equal(stripAnsi(input), 'abcde')
  assert.equal(parseAnsi(input).map(segment => segment.text).join(''), 'abcde')
  assert.equal(hasAnsi(input), true)
  assert.equal(hasAnsi('plain'), false)
})

test('carries style across lines and supports explicit reset', () => {
  const lines = parseAnsiLines(['\x1b[94mx', 'y\x1b[0mz'])
  assert.equal(lines[1][0].style.fgIndex, 12)
  assert.deepEqual(lines[1][1].style, {})
  const parser = createAnsiParser()
  parser.parse('\x1b[31mred')
  parser.reset()
  assert.deepEqual(parser.parse('plain')[0].style, {})
})

test('ignores malformed and unsupported SGR without throwing', () => {
  assert.doesNotThrow(() => parseAnsi('\x1b[38;5;999mA\x1b[38;2;1;2mB\x1b[?25lC'))
  assert.equal(stripAnsi('\x1b[38;5;999mA\x1b[?25lB'), 'AB')
})

test('restores parser state at a page boundary', () => {
  const parser = createAnsiParser()
  parser.parse('\x1b[31mred')
  const checkpoint = parser.snapshot()
  parser.parse('\x1b[0mnormal')
  parser.restore(checkpoint)
  assert.equal(parser.parse('still red')[0].style.fgIndex, 1)
})
