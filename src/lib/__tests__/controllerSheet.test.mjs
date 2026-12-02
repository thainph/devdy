import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import { sheetHeight } from '../controllerSheet.ts'

describe('sheetHeight', () => {
  it('follows the visible height when known (keyboard up)', () => {
    assert.equal(sheetHeight(400, false), '160px')
    assert.equal(sheetHeight(400, true), '340px')
  })

  it('falls back to dvh before the first viewport reading', () => {
    assert.equal(sheetHeight(null, false), '40dvh')
    assert.equal(sheetHeight(undefined, true), '85dvh')
    assert.equal(sheetHeight(0, false), '40dvh')
  })
})
