// Puts the transcript back where the reader was when it jumps to the top on its
// own — see `lib/scrollJumpGuard.ts` for why it happens and what counts.
//
// Call `onScroll()` first thing in the scroller's scroll handler: true means
// the event was the jump (or the guard's own correction) and the rest of the
// handler (auto-loading older pages at the top, above all) should skip it.
// Call `allow()` before a programmatic move that may land near the top
// (opening a run, jumping to a prompt), and `reset()` when the scroller shows
// another run.
import { onBeforeUnmount, watch, type Ref } from 'vue'
import { isScrollKey } from '@/lib/followScroll'
import { canHold, isUnexplainedJump, RESTORE_WINDOW_MS } from '@/lib/scrollJumpGuard'

export interface JumpRestore {
  /** What noticed it: a scroll event, a size change, or the slow tick. */
  trigger: 'scroll' | 'resize' | 'tick' | 'render'
  from: number
  to: number
  scrollHeight: number
  clientHeight: number
  following: boolean
  msSinceInput: number
}

interface Options {
  scrollEl: Ref<HTMLElement | null>
  /** Follow mode is on: the place to go back to is the end, not the old offset. */
  following: () => boolean
  /** A jump was caught (diagnostics). */
  onJump?: (info: JumpRestore) => void
}

const ALLOW_MS = 3000
const TICK_MS = 250

export function useScrollJumpGuard(o: Options) {
  let lastTop = 0
  let lastInputAt = -Infinity
  let allowedUntil = 0
  let pending: { top: number; until: number } | null = null
  let frame = 0

  // Held (a scrollbar drag, a text selection): input until released.
  let pointerHeld = false
  const noteInput = () => {
    lastInputAt = performance.now()
    cancelPending()
  }
  const onPointerDown = () => {
    pointerHeld = true
    noteInput()
  }
  const onPointerUp = () => {
    if (!pointerHeld) return
    pointerHeld = false
    noteInput()
  }
  const onKey = (e: KeyboardEvent) => {
    const t = e.target as HTMLElement | null
    const inEditable = !!t && (t.isContentEditable || t.tagName === 'INPUT' || t.tagName === 'TEXTAREA' || t.tagName === 'SELECT')
    if (isScrollKey(e.key, inEditable)) noteInput()
  }
  const INPUTS = ['wheel', 'touchstart', 'touchmove'] as const
  for (const t of INPUTS) window.addEventListener(t, noteInput, { capture: true, passive: true })
  window.addEventListener('keydown', onKey, { capture: true, passive: true })
  window.addEventListener('pointerdown', onPointerDown, { capture: true, passive: true })
  window.addEventListener('pointerup', onPointerUp, { capture: true, passive: true })
  window.addEventListener('pointercancel', onPointerUp, { capture: true, passive: true })

  function cancelPending() {
    pending = null
    if (frame) cancelAnimationFrame(frame)
    frame = 0
  }

  // Put `pending.top` back as soon as the content holds it again.
  function tryRestore(): boolean {
    const el = o.scrollEl.value
    if (!el || !pending) return false
    if (performance.now() > pending.until) {
      cancelPending()
      return false
    }
    // Following: back to the end, wherever it is now.
    if (o.following()) pending.top = Math.max(0, el.scrollHeight - el.clientHeight)
    if (!canHold(pending.top, el.scrollHeight, el.clientHeight)) {
      frame = requestAnimationFrame(() => {
        frame = 0
        tryRestore()
      })
      return false
    }
    const top = pending.top
    cancelPending()
    lastTop = top
    el.scrollTop = top
    return true
  }

  function onScroll(): boolean {
    return check('scroll')
  }

  function check(trigger: JumpRestore['trigger']): boolean {
    const el = o.scrollEl.value
    // Out of the document / hidden (a kept-alive view): every read is 0. Keep
    // the last position, to put back if it comes back at the top.
    if (!el || !el.isConnected || !el.clientHeight) return false
    const top = el.scrollTop
    if (pending) {
      // Still collapsed (or the correction's own event): wait for it.
      if (Math.abs(top - pending.top) > 1) {
        tryRestore()
        return true
      }
      cancelPending()
    }
    const now = performance.now()
    const msSinceInput = pointerHeld ? 0 : now - lastInputAt
    if (isUnexplainedJump({ from: lastTop, to: top, msSinceInput, allowed: now < allowedUntil })) {
      o.onJump?.({
        trigger,
        from: lastTop,
        to: top,
        scrollHeight: el.scrollHeight,
        clientHeight: el.clientHeight,
        following: o.following(),
        msSinceInput: Math.round(msSinceInput),
      })
      pending = { top: lastTop, until: now + RESTORE_WINDOW_MS }
      tryRestore()
      return true
    }
    lastTop = top
    return false
  }

  /**
   * Look now (after a re-render that swapped the content in place: no size
   * change, no scroll event — e.g. the whole window re-mounted).
   */
  function checkNow(): boolean {
    return check('render')
  }

  /** A programmatic move is coming: let it land wherever it lands. */
  function allow(ms = ALLOW_MS) {
    allowedUntil = performance.now() + ms
    cancelPending()
  }

  /** Another run (or a new scroller): start from where it is now. */
  function reset() {
    cancelPending()
    lastTop = o.scrollEl.value?.scrollTop ?? 0
    allow()
  }

  // WebKit fires no scroll event when it drops the position this way (the
  // scroller re-attached, or clamped by a collapse): look again whenever the
  // scroller or its content changes size, and on a slow tick.
  let ro: ResizeObserver | null = null
  let mo: MutationObserver | null = null
  function observe(el: HTMLElement | null) {
    ro?.disconnect()
    mo?.disconnect()
    ro = null
    mo = null
    if (!el || typeof ResizeObserver === 'undefined') return
    const r = new ResizeObserver(() => { check('resize') })
    r.observe(el)
    for (const child of Array.from(el.children)) r.observe(child)
    // The content swapped (loading → transcript): watch the new children too.
    mo = new MutationObserver((records) => {
      for (const m of records) {
        for (const n of m.addedNodes) if (n instanceof Element) r.observe(n)
        for (const n of m.removedNodes) if (n instanceof Element) r.unobserve(n)
      }
    })
    mo.observe(el, { childList: true })
    ro = r
  }
  const tick = setInterval(() => {
    const el = o.scrollEl.value
    if (el?.isConnected && el.clientHeight) check('tick')
  }, TICK_MS)

  watch(o.scrollEl, (el) => {
    reset()
    observe(el)
  }, { immediate: true, flush: 'post' })

  onBeforeUnmount(() => {
    clearInterval(tick)
    ro?.disconnect()
    mo?.disconnect()
    cancelPending()
    for (const t of INPUTS) window.removeEventListener(t, noteInput, { capture: true })
    window.removeEventListener('keydown', onKey, { capture: true })
    window.removeEventListener('pointerdown', onPointerDown, { capture: true })
    window.removeEventListener('pointerup', onPointerUp, { capture: true })
    window.removeEventListener('pointercancel', onPointerUp, { capture: true })
  })

  return { onScroll, checkNow, allow, reset }
}
