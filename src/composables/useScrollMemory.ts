// Remember and restore the reading position of a session.
//
// The anchor is the prompt (user turn) at the top of the viewport — see
// `SessionScrollMemo` for why a raw scrollTop can't be replayed. Capturing is
// debounced off the scroll handler and done once more right before the view
// switches to another run or unmounts (after that, the DOM no longer shows this
// run). Whether a position is used at all is `lib/sessionLanding.ts`'s call.
//
// Restoring must never fight the reader: it happens once, on opening, and the
// short re-anchoring after it ends at their first input anywhere.
import { nextTick, type Ref } from 'vue'
import { useSessionScrollStore, type SessionScrollMemo } from '@/stores/sessionScroll'
import type { PromptTurn } from '@/composables/useTurnNavigator'
import { shouldReturn } from '@/lib/sessionLanding'

const CAPTURE_DEBOUNCE_MS = 300
/** How long late layout (markdown, mermaid, images) may still shift the anchor. */
const HOLD_MS = 1500
/** How long a restored position may still be given up for late new content. */
const RECHECK_MS = 5000
const INPUT_EVENTS = ['wheel', 'pointerdown', 'keydown', 'touchstart'] as const

interface Options {
  runId: Ref<string | null>
  projectId: Ref<string>
  scrollEl: Ref<HTMLElement | null>
  /** Prompts in the loaded window, in order. */
  turns: Ref<PromptTurn[]>
  /** Session-wide index of the loaded window's first prompt. */
  loadedTurnOffset: Ref<number>
  /** Whole-session prompt list (offsets known once the log scan resolves). */
  navTurns: Ref<{ label: string; offset?: number }[]>
  activeEntryIndex: () => number
  /** Timestamp of the prompt at `entryIndex`, when known. */
  turnTs: (entryIndex: number) => number | undefined
  /** Whether the loaded window runs to the end of the log (no newer records below). */
  reachesEnd: () => boolean
  isNearBottom: (el: HTMLElement) => boolean
  /** Whether the pane shows real content (not a loading / empty state). */
  isReady: () => boolean
  /** `tailMark` of the conversation; null when its end isn't loaded. */
  tail: () => string | null
  /** The run waits for a permission or an answer. */
  isWaiting: () => boolean
  /** Load a window starting at the prompt `seq` (byte `offset`), if the pane supports it. */
  jumpTo: (seq: number, offset: number) => Promise<void>
  /**
   * Prepend the next older page, keeping the viewport put; false when there is
   * none (or the pane doesn't page).
   */
  loadOlder?: () => Promise<boolean>
}

/** Pages the restore may pull in above the anchor before giving up. */
const MAX_OLDER_PAGES = 20

function frame() {
  return new Promise<void>((resolve) => requestAnimationFrame(() => resolve()))
}

export function useScrollMemory(o: Options) {
  const store = useSessionScrollStore()

  let pendingTimer: ReturnType<typeof setTimeout> | null = null
  let pendingRunId: string | null = null
  let restoring = false
  let releaseHold: (() => void) | null = null
  // The end of the conversation last seen per run: a window opened mid-log
  // doesn't hold it.
  const seenTail = new Map<string, string>()
  // The position just restored, until the reader takes over.
  let restored: { runId: string; at: number } | null = null

  function noteTail(runId: string | null = o.runId.value): string | undefined {
    if (!runId) return undefined
    const tail = o.tail()
    if (tail) seenTail.set(runId, tail)
    return seenTail.get(runId)
  }

  function onInput() {
    restored = null
    releaseHold?.()
  }
  for (const e of INPUT_EVENTS) window.addEventListener(e, onInput, { passive: true, capture: true })
  // A reload or the window closing unmounts nothing.
  window.addEventListener('pagehide', leave)

  function turnEl(root: HTMLElement, entryIndex: number) {
    return root.querySelector<HTMLElement>(`[data-user-turn="${entryIndex}"]`)
  }

  function capture(runId: string) {
    const el = o.scrollEl.value
    // No height: off screen (a kept-alive view), where every read is 0.
    if (!el || !el.clientHeight || restoring || runId !== o.runId.value || !o.isReady()) return
    if (o.isNearBottom(el)) {
      store.forget(runId)
      return
    }
    const tail = noteTail(runId)
    const turns = o.turns.value
    // Above the first loaded prompt → anchor on it with a negative delta.
    const local = Math.max(0, turns.findIndex((t) => t.entryIndex === o.activeEntryIndex()))
    const turn = turns[local]
    const node = turn ? turnEl(el, turn.entryIndex) : null
    if (!turn || !node) {
      store.save(runId, { projectId: o.projectId.value, turnSeq: -1, turnLabel: '', delta: 0, scrollTop: el.scrollTop, tail })
      return
    }
    const seq = o.loadedTurnOffset.value + local
    store.save(runId, {
      projectId: o.projectId.value,
      turnSeq: seq,
      turnOffset: o.navTurns.value[seq]?.offset,
      turnLabel: turn.label,
      turnTs: o.turnTs(turn.entryIndex),
      labelFromEnd: o.reachesEnd() ? turns.slice(local + 1).filter((t) => t.label === turn.label).length : undefined,
      delta: el.getBoundingClientRect().top - node.getBoundingClientRect().top,
      scrollTop: el.scrollTop,
      tail,
    })
  }

  /** Call from the pane's scroll handler. */
  function schedule() {
    const runId = o.runId.value
    if (!runId || restoring) return
    if (pendingTimer && pendingRunId !== runId) flush()
    if (pendingTimer) clearTimeout(pendingTimer)
    pendingRunId = runId
    pendingTimer = setTimeout(flush, CAPTURE_DEBOUNCE_MS)
  }

  /**
   * The reader leaves the run on screen: keep its position as of now. Call
   * while the pane still shows it (its entries and, best, its DOM).
   */
  function leave() {
    flush()
    const runId = o.runId.value
    if (!runId) return
    capture(runId)
    // Off screen already: the last captured position, left just now.
    const memo = store.get(runId)
    if (memo && o.isReady()) store.save(runId, { ...memo, tail: noteTail(runId) })
  }

  /** Capture a pending position now. */
  function flush() {
    if (!pendingTimer) return
    clearTimeout(pendingTimer)
    pendingTimer = null
    const runId = pendingRunId
    pendingRunId = null
    if (runId) capture(runId)
  }

  // The loaded prompt matching the memo. The session index drifts (the
  // whole-session scan may lag a live run's newest prompts, or not have
  // resolved yet), so it can land on ANOTHER prompt with the same label — a
  // repeated "ok" / "continue" — and park the reader far from where they were.
  // When several prompts share the label, the timestamp decides, else the
  // anchor's rank among them counted from the end of the log (Devdy's own logs
  // often carry no timestamp on prompts); the index is the last resort.
  function locate(memo: SessionScrollMemo): number | null {
    const turns = o.turns.value
    const same = turns.filter((t) => t.label === memo.turnLabel)
    if (!same.length) return null
    if (memo.turnTs !== undefined) {
      let best: { entryIndex: number; gap: number } | null = null
      for (const t of same) {
        const ts = o.turnTs(t.entryIndex)
        if (ts === undefined) continue
        const gap = Math.abs(ts - memo.turnTs)
        if (!best || gap < best.gap) best = { entryIndex: t.entryIndex, gap }
      }
      if (best) return best.entryIndex
    }
    if (memo.labelFromEnd !== undefined && o.reachesEnd()) {
      // Fewer of them loaded than the rank needs: the anchor is further up,
      // and any of the loaded ones would be the wrong prompt.
      return same[same.length - 1 - memo.labelFromEnd]?.entryIndex ?? null
    }
    if (same.length === 1) return same[0].entryIndex
    const byIndex = turns[memo.turnSeq - o.loadedTurnOffset.value]
    if (byIndex && byIndex.label === memo.turnLabel) return byIndex.entryIndex
    return same[same.length - 1].entryIndex
  }

  // The scrollTop that puts the anchor `delta` px past the viewport top, or
  // null when the anchor isn't on screen.
  function target(entryIndex: number, delta: number): number | null {
    const root = o.scrollEl.value
    const node = root && turnEl(root, entryIndex)
    if (!root || !node) return null
    const current = root.getBoundingClientRect().top - node.getBoundingClientRect().top
    return root.scrollTop + delta - current
  }

  function apply(memo: SessionScrollMemo) {
    const entryIndex = locate(memo)
    if (entryIndex === null) return
    const { delta } = memo
    const root = o.scrollEl.value
    const top = target(entryIndex, delta)
    if (root && top !== null && top !== root.scrollTop) root.scrollTop = top
  }

  // A ranked anchor (see `locate`) needs that many prompts with its label
  // loaded: page older content in until they are.
  async function loadRanked(memo: SessionScrollMemo, runId: string) {
    if (memo.labelFromEnd === undefined || memo.turnTs !== undefined || !o.loadOlder || !o.reachesEnd()) return
    for (let i = 0; i < MAX_OLDER_PAGES; i++) {
      const loaded = o.turns.value.filter((t) => t.label === memo.turnLabel).length
      if (loaded > memo.labelFromEnd) return
      if (!(await o.loadOlder())) return
      await nextTick()
      await frame()
      if (o.runId.value !== runId) return
    }
  }

  // The reader was parked above the anchor prompt (a stretch with no prompt of
  // its own, e.g. older pages they had loaded), further up than the reopened
  // window reaches: the browser would clamp that to the very top. Page older
  // content in until the spot exists again.
  async function loadAbove(entryIndex: number, delta: number, runId: string) {
    if (!o.loadOlder) return
    for (let i = 0; i < MAX_OLDER_PAGES; i++) {
      const top = target(entryIndex, delta)
      if (top === null || top >= 0) return
      if (!(await o.loadOlder())) return
      await nextTick()
      await frame()
      if (o.runId.value !== runId) return
    }
  }

  // Markdown, mermaid and images keep laying out after the first frame, which
  // shifts the anchor. Re-apply on every resize for a short while, until the
  // reader takes over (`onInput`). The anchor is looked up each time: older
  // entries landing above shift its index.
  function hold(memo: SessionScrollMemo) {
    releaseHold?.()
    const root = o.scrollEl.value
    if (!root) return
    const ro = new ResizeObserver(() => apply(memo))
    ro.observe(root)
    for (const child of Array.from(root.children)) ro.observe(child)
    const timer = setTimeout(() => release(), HOLD_MS)
    function release() {
      ro.disconnect()
      clearTimeout(timer)
      if (releaseHold === release) releaseHold = null
    }
    releaseHold = release
  }

  /** Whether `runId` opens at its remembered position (its content is loaded). */
  function canRestore(runId: string): boolean {
    const memo = store.get(runId)
    return (
      !!memo &&
      shouldReturn({
        leftAt: memo.updatedAt,
        leftTail: memo.tail,
        tail: o.tail(),
        waiting: o.isWaiting(),
        now: Date.now(),
      })
    )
  }

  /**
   * Content came in right after `restore` from a source that lagged (a cached
   * copy caught up): true when the position no longer holds, so the caller
   * shows the newest output instead. Never once the reader did anything.
   */
  function outdated(runId: string): boolean {
    if (restored?.runId !== runId || Date.now() - restored.at > RECHECK_MS) return false
    const tail = o.tail()
    if (!tail || tail === seenTail.get(runId)) return false
    forget(runId)
    return true
  }

  /**
   * Put the pane back where the reader left `runId`. Resolves false when there
   * is nothing to restore (or the anchor is gone) — the caller then falls back
   * to its default of showing the latest output.
   */
  async function restore(runId: string, logSize?: number): Promise<boolean> {
    releaseHold?.()
    restored = null
    const memo = store.get(runId)
    if (!memo) return false
    if (!canRestore(runId)) {
      store.forget(runId)
      return false
    }
    if (memo.tail) seenTail.set(runId, memo.tail)
    restoring = true
    try {
      await nextTick()
      await frame()
      if (o.runId.value !== runId || !o.scrollEl.value) return false

      if (memo.turnSeq < 0) {
        if (o.turns.value.length) return false
        o.scrollEl.value.scrollTop = memo.scrollTop
        return true
      }

      await loadRanked(memo, runId)
      if (o.runId.value !== runId) return false
      let entryIndex = locate(memo)
      const offset = memo.turnOffset
      if (entryIndex === null && offset !== undefined && (logSize === undefined || offset < logSize)) {
        await o.jumpTo(memo.turnSeq, offset)
        await nextTick()
        await frame()
        if (o.runId.value !== runId) return false
        entryIndex = locate(memo)
      }
      if (entryIndex === null) {
        store.forget(runId)
        return false
      }
      await loadAbove(entryIndex, memo.delta, runId)
      if (o.runId.value !== runId) return false
      apply(memo)
      hold(memo)
      restored = { runId, at: Date.now() }
      return true
    } finally {
      restoring = false
    }
  }

  function forget(runId: string) {
    if (pendingRunId === runId) {
      if (pendingTimer) clearTimeout(pendingTimer)
      pendingTimer = null
      pendingRunId = null
    }
    restored = null
    releaseHold?.()
    store.forget(runId)
  }

  /** Call from `onBeforeUnmount`, after `leave`. */
  function dispose() {
    onInput()
    if (pendingTimer) clearTimeout(pendingTimer)
    pendingTimer = null
    for (const e of INPUT_EVENTS) window.removeEventListener(e, onInput, { capture: true })
    window.removeEventListener('pagehide', leave)
  }

  return { schedule, leave, noteTail, canRestore, restore, outdated, forget, dispose }
}
