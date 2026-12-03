import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import { sheetDragOffset, shouldDismissSheet } from '../controllerSheetDrag.ts'

describe('sheetDragOffset', () => {
  it('follows a downward drag', () => {
    assert.equal(sheetDragOffset(100, 160), 60)
  })

  it('never lifts the sheet above its rest position', () => {
    assert.equal(sheetDragOffset(100, 40), 0)
  })
})

describe('shouldDismissSheet', () => {
  it('closes past a quarter of a short sheet', () => {
    assert.equal(shouldDismissSheet(50, 1000, 200), true)
    assert.equal(shouldDismissSheet(49, 1000, 200), false)
  })

  it('caps the distance on a tall sheet', () => {
    assert.equal(shouldDismissSheet(120, 1000, 800), true)
    assert.equal(shouldDismissSheet(119, 1000, 800), false)
  })

  it('closes on a quick flick', () => {
    assert.equal(shouldDismissSheet(40, 60, 800), true)
  })

  it('ignores a tap-sized move however fast', () => {
    assert.equal(shouldDismissSheet(10, 5, 800), false)
  })

  it('never closes on an upward or zero drag', () => {
    assert.equal(shouldDismissSheet(0, 10, 800), false)
    assert.equal(shouldDismissSheet(-50, 10, 800), false)
  })

  it('falls back to the cap when the height is unknown', () => {
    assert.equal(shouldDismissSheet(120, 1000, 0), true)
    assert.equal(shouldDismissSheet(80, 1000, 0), false)
  })
})
