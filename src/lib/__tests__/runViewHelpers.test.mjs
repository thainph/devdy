import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import {
  HISTORY_STATUS_DOT,
  historyStatusLabelKey,
  visibleHistoryStatuses,
  chipModelOptions,
  turnNavDirection,
  resolveSidePanelId,
  scoreMention,
  TOOL_FLASH,
  revealAndFlash,
  mergeNavTurns,
} from '../runViewHelpers.ts'

describe('history status helpers', () => {
  it('has a dot for every non-All status', () => {
    assert.equal(HISTORY_STATUS_DOT.waiting, 'bg-warning')
    assert.equal(HISTORY_STATUS_DOT.unread, 'bg-primary')
    assert.equal(HISTORY_STATUS_DOT.running, 'bg-success')
    assert.equal(HISTORY_STATUS_DOT[''], undefined)
  })

  it('maps a status to its label key, All for empty', () => {
    assert.equal(historyStatusLabelKey(''), 'run.historyStatus.all')
    assert.equal(historyStatusLabelKey('waiting'), 'run.historyStatus.waiting')
  })

  it('lists All, statuses with sessions and the picked one', () => {
    const counts = { '': 5, waiting: 0, unread: 2, running: 0 }
    assert.deepEqual(visibleHistoryStatuses(counts, ''), ['', 'unread'])
    assert.deepEqual(visibleHistoryStatuses(counts, 'running'), ['', 'unread', 'running'])
  })
})

describe('chipModelOptions', () => {
  it('drops the Default entry and shortens labels', () => {
    const out = chipModelOptions([
      { value: '', label: 'Default' },
      { value: 'claude-opus-5-5', label: 'Opus long' },
      { value: 'weird', label: 'Weird model' },
    ])
    assert.deepEqual(out, [
      { value: 'claude-opus-5-5', label: 'Opus 5.5' },
      { value: 'weird', label: 'weird' },
    ])
  })
})

describe('turnNavDirection', () => {
  const k = (o) => ({ metaKey: false, ctrlKey: false, altKey: false, key: '', ...o })
  it('needs ⌘/Ctrl and ⌥ together', () => {
    assert.equal(turnNavDirection(k({ metaKey: true, key: 'ArrowUp' })), null)
    assert.equal(turnNavDirection(k({ altKey: true, key: 'ArrowUp' })), null)
    assert.equal(turnNavDirection(k({ metaKey: true, altKey: true, key: 'ArrowUp' })), 'prev')
    assert.equal(turnNavDirection(k({ ctrlKey: true, altKey: true, key: 'ArrowDown' })), 'next')
  })
  it('ignores other keys', () => {
    assert.equal(turnNavDirection(k({ metaKey: true, altKey: true, key: 'ArrowLeft' })), null)
  })
})

describe('resolveSidePanelId', () => {
  const available = [{ id: 'workers' }, { id: 'messages' }, { id: 'files' }]
  const base = { narrow: false, overlay: null, chosen: undefined, defaultWorkers: false, available }
  it('uses the overlay while narrow', () => {
    assert.equal(resolveSidePanelId({ ...base, narrow: true, overlay: 'files', chosen: 'messages' }), 'files')
    assert.equal(resolveSidePanelId({ ...base, narrow: true }), null)
  })
  it('opens Worker by default only when there are workers', () => {
    assert.equal(resolveSidePanelId(base), null)
    assert.equal(resolveSidePanelId({ ...base, defaultWorkers: true }), 'workers')
  })
  it('follows the persisted choice', () => {
    assert.equal(resolveSidePanelId({ ...base, chosen: 'none', defaultWorkers: true }), null)
    assert.equal(resolveSidePanelId({ ...base, chosen: 'files' }), 'files')
  })
  it('never opens a panel not on offer', () => {
    assert.equal(resolveSidePanelId({ ...base, chosen: 'bash' }), null)
  })
})

describe('scoreMention', () => {
  it('ranks exact basename > prefix > substring > path > fuzzy', () => {
    const q = 'run'
    const exact = scoreMention('src/run', q)
    const prefix = scoreMention('src/runView.ts', q)
    const sub = scoreMention('src/myrun.ts', q)
    const path = scoreMention('run/x.ts', q)
    const fuzzy = scoreMention('src/r-u-n.ts', q)
    assert.equal(exact, 1000)
    assert.ok(exact > prefix && prefix > sub && sub > path && path > fuzzy && fuzzy > 0)
  })
  it('returns -1 when the query is not a subsequence', () => {
    assert.equal(scoreMention('src/abc.ts', 'zzz'), -1)
  })
  it('is case-insensitive on the path', () => {
    assert.equal(scoreMention('SRC/RunView.ts', 'runview.ts'), 1000)
  })
})

describe('revealAndFlash', () => {
  it('scrolls to centre and flashes the classes', async () => {
    const added = new Set()
    let opts = null
    const el = {
      scrollIntoView: (o) => { opts = o },
      classList: {
        add: (...c) => c.forEach((x) => added.add(x)),
        remove: (...c) => c.forEach((x) => added.delete(x)),
      },
    }
    revealAndFlash(el, true)
    assert.deepEqual(opts, { block: 'center', behavior: 'auto' })
    assert.deepEqual([...added], TOOL_FLASH)
    revealAndFlash(el, false)
    assert.equal(opts.behavior, 'smooth')
  })
})

describe('mergeNavTurns', () => {
  const t = (label) => ({ label })
  it('before the scan places the window, prefers a scan at least as long', () => {
    assert.deepEqual(mergeNavTurns([t('a'), t('b')], [t('b')], null), [t('a'), t('b')])
    assert.deepEqual(mergeNavTurns([], [t('x')], null), [t('x')])
    assert.deepEqual(mergeNavTurns([t('a')], [t('a'), t('b')], null), [t('a'), t('b')])
  })
  it('appends loaded prompts the scan does not list yet', () => {
    const scan = [t('a'), t('b'), t('c')]
    // window starts at prompt 1: b, c known; d new
    assert.deepEqual(mergeNavTurns(scan, [t('b'), t('c'), t('d')], 1), [t('a'), t('b'), t('c'), t('d')])
    // nothing new
    const same = mergeNavTurns(scan, [t('b'), t('c')], 1)
    assert.equal(same, scan)
  })
})
