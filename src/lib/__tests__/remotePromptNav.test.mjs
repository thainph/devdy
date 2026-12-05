import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  loadedOffset,
  locatePrompt,
  nextPromptTarget,
  prevPromptTarget,
  promptsBefore,
  sessionNavTurns,
} from '../remoteDesktop/promptNav.ts'
import { joinWindows } from '../../controller/historyCache.ts'

const idx = [
  { offset: 10, text: 'one', ts: 1 },
  { offset: 50, text: 'two', ts: null },
  { offset: 90, text: 'three', ts: 3 },
  { offset: 130, text: '', ts: 4 },
]
const label = (t) => t.toUpperCase()

test('a window start maps to the session index of its first prompt', () => {
  assert.equal(promptsBefore(idx, 0), 0)
  assert.equal(promptsBefore(idx, 10), 0)
  assert.equal(promptsBefore(idx, 11), 1)
  assert.equal(promptsBefore(idx, 90), 2)
  assert.equal(promptsBefore(idx, 10_000), 4)
  assert.equal(promptsBefore([], 5), 0)
})

test('without a known start the loaded prompts are the tail', () => {
  assert.equal(loadedOffset(idx, 50, 3), 1)
  assert.equal(loadedOffset(idx, null, 3), 1)
  assert.equal(loadedOffset(idx, null, 9), 0)
  assert.equal(loadedOffset(null, 50, 3), 0)
})

test('the list is the whole index plus prompts sent since it was read', () => {
  const loaded = [{ label: 'THREE' }, { label: '' }, { label: 'LIVE', ts: 9 }]
  const turns = sessionNavTurns(idx, loaded, 2, label)
  assert.deepEqual(
    turns.map((t) => t.label),
    ['ONE', 'TWO', 'THREE', '', 'LIVE'],
  )
  assert.deepEqual(turns[1], { label: 'TWO', offset: 50 })
  assert.deepEqual(turns[0], { label: 'ONE', ts: 1, offset: 10 })
  // Nothing new: just the index.
  assert.equal(sessionNavTurns(idx, loaded.slice(0, 2), 2, label).length, 4)
  // An older Host: the loaded prompts alone.
  assert.deepEqual(sessionNavTurns(null, loaded, 0, label), loaded)
})

test('a prompt is scrolled to when loaded, else opened at its record', () => {
  const turns = sessionNavTurns(idx, [], 0, label)
  // The latest window holds prompts 2..3.
  const latest = { offset: 2, count: 2 }
  assert.deepEqual(locatePrompt(3, turns, latest, null), { kind: 'shown', local: 1 })
  assert.deepEqual(locatePrompt(0, turns, latest, null), { kind: 'open', offset: 10 })
  // A mid-log window shows prompt 0; prompt 3 is back in the latest.
  const mid = { offset: 0, count: 1 }
  assert.deepEqual(locatePrompt(0, turns, mid, latest), { kind: 'shown', local: 0 })
  assert.deepEqual(locatePrompt(3, turns, mid, latest), { kind: 'latest', local: 1 })
  assert.deepEqual(locatePrompt(1, turns, mid, latest), { kind: 'open', offset: 50 })
  assert.equal(locatePrompt(9, turns, mid, latest), null)
  assert.equal(locatePrompt(-1, turns, mid, latest), null)
  // A loaded-only row has no record to open.
  assert.equal(locatePrompt(0, [{ label: 'x' }], { offset: 1, count: 0 }, null), null)
})

test('stepping from above the window goes to the prompts around it', () => {
  assert.equal(prevPromptTarget(-1, 5), 4)
  assert.equal(nextPromptTarget(-1, 5), 5)
  assert.equal(prevPromptTarget(7, 5), 6)
  assert.equal(nextPromptTarget(7, 5), 8)
})

test('a mid-log window that paged down joins the latest window', () => {
  const upper = { lines: ['a'], segments: [{ start: 0, count: 1 }], start: 0, end: 40, hasOlder: false, logId: 'L', preamble: null }
  const lower = { lines: ['b', 'c'], segments: [{ start: 40, count: 2 }], start: 40, end: 99, hasOlder: true, logId: 'L', preamble: 'init' }
  assert.deepEqual(joinWindows(upper, lower), {
    lines: ['a', 'b', 'c'],
    segments: [{ start: 0, count: 1 }, { start: 40, count: 2 }],
    start: 0,
    end: 99,
    hasOlder: false,
    logId: 'L',
    preamble: 'init',
  })
  assert.equal(joinWindows({ ...upper, end: 39 }, lower), null)
  assert.equal(joinWindows(upper, { ...lower, logId: 'M' }), null)
})
