// Diagnostics for the run view's transcript jumping to the top on its own — a
// bug that shows up now and then in real use and could not be reproduced on
// demand. When a watched scroller lands near the top without the reader
// scrolling there, a record of what led to it (recent clicks / focus changes,
// the code that last set scrollTop, the focused element, the selection) goes
// to the app log through `log_scroll_diag`. UI state only, never message text.
// Temporary: remove once the cause is found.
import { onBeforeUnmount, watch } from 'vue'
import { invoke } from '@/lib/tauri'

/** A drop this large, ending this close to the top, counts as a jump. */
const JUMP_MIN_DROP = 800
const TOP_ZONE = 200
/** Wheel / keys / touch this recent mean the reader scrolled there. */
const USER_SCROLL_MS = 600
/** A freshly mounted scroller still at the top this long after mounting. */
const MOUNT_SETTLE_MS = 1500
const MAX_REPORTS = 30
const MIN_REPORT_GAP_MS = 2000

interface Options {
  /** The transcript scrollers to watch (null while not mounted). */
  scrollers: () => (HTMLElement | null)[]
  /** What the view is showing, added to each record. */
  context: () => Record<string, unknown>
}

function describe(node: Node | EventTarget | null | undefined): string {
  if (!node) return 'none'
  if (node === window) return 'window'
  if (node === document) return 'document'
  const el = node instanceof Element ? node : node instanceof Node ? node.parentElement : null
  if (!el) return 'other'
  const cls = typeof el.className === 'string' ? el.className.trim().split(/\s+/).slice(0, 4).join('.') : ''
  const role = el.getAttribute('role')
  const entry = el.closest('[data-entry]') ? ' in-entry' : ''
  return `${el.tagName.toLowerCase()}${cls ? '.' + cls : ''}${role ? `[role=${role}]` : ''}${entry}`
}

function stackFrames(): string {
  return (new Error().stack ?? '').split('\n').slice(2, 8).map((l) => l.trim()).join(' | ')
}

export function useScrollJumpDiag(o: Options) {
  const t0 = performance.now()
  const events: { at: number; what: string }[] = []
  let lastUserScroll = -Infinity
  let reports = 0
  let lastReport = -Infinity

  function note(what: string) {
    events.push({ at: performance.now(), what })
    if (events.length > 30) events.shift()
  }

  const onUserScroll = (e: Event) => {
    lastUserScroll = performance.now()
    if (e.type === 'keydown') note(`keydown ${(e as KeyboardEvent).key}`)
  }
  const onEvent = (e: Event) => note(`${e.type} ${describe(e.target)}`)
  const onVisibility = () => note(`visibility ${document.visibilityState}`)
  for (const t of ['wheel', 'keydown', 'touchmove']) window.addEventListener(t, onUserScroll, { capture: true, passive: true })
  for (const t of ['pointerdown', 'click', 'focusin', 'focus', 'blur']) window.addEventListener(t, onEvent, { capture: true, passive: true })
  document.addEventListener('visibilitychange', onVisibility)

  interface Watched {
    el: HTMLElement
    mountedAt: number
    lastTop: number
    sets: { at: number; what: string; stack: string }[]
    /** Recent DOM changes in the transcript (nodes added / removed, where). */
    muts: { at: number; what: string }[]
    mo: MutationObserver | null
    onScroll: () => void
    mountTimer: ReturnType<typeof setTimeout>
    restore: () => void
  }
  const watched = new Map<HTMLElement, Watched>()

  function report(w: Watched, kind: string, from: number, to: number, extra?: Record<string, unknown>) {
    const now = performance.now()
    if (reports >= MAX_REPORTS || now - lastReport < MIN_REPORT_GAP_MS) return
    reports++
    lastReport = now
    const sel = window.getSelection()
    const record = {
      kind,
      at: new Date().toISOString(),
      from: Math.round(from),
      to: Math.round(to),
      scrollHeight: w.el.scrollHeight,
      clientHeight: w.el.clientHeight,
      msSinceMount: Math.round(now - w.mountedAt),
      msSinceViewOpen: Math.round(now - t0),
      msSinceUserScroll: Number.isFinite(lastUserScroll) ? Math.round(now - lastUserScroll) : null,
      hidden: document.hidden,
      hasFocus: document.hasFocus(),
      active: describe(document.activeElement),
      selection: sel ? { collapsed: sel.isCollapsed, anchor: describe(sel.anchorNode), focus: describe(sel.focusNode) } : null,
      view: o.context(),
      events: events.slice(-15).map((e) => `-${Math.round(now - e.at)}ms ${e.what}`),
      sets: w.sets.filter((s) => now - s.at < 3000).map((s) => `-${Math.round(now - s.at)}ms ${s.what} :: ${s.stack}`),
      muts: w.muts.filter((m) => now - m.at < 1500).map((m) => `-${Math.round(now - m.at)}ms ${m.what}`),
      ...extra,
    }
    void invoke('log_scroll_diag', { record: JSON.stringify(record) }).catch(() => {})
    // Where it ended up: a reload passes through the top on its way back down.
    setTimeout(() => {
      const after = {
        kind: 'after',
        of: record.at,
        connected: w.el.isConnected,
        top: Math.round(w.el.scrollTop),
        scrollHeight: w.el.scrollHeight,
        clientHeight: w.el.clientHeight,
        view: o.context(),
      }
      void invoke('log_scroll_diag', { record: JSON.stringify(after) }).catch(() => {})
    }, 2500)
  }

  function attach(el: HTMLElement) {
    const proto = Object.getOwnPropertyDescriptor(Element.prototype, 'scrollTop')!
    const w: Watched = {
      el,
      mountedAt: performance.now(),
      lastTop: el.scrollTop,
      sets: [],
      muts: [],
      mo: null,
      onScroll: () => {},
      mountTimer: setTimeout(() => {}, 0),
      restore: () => {},
    }
    const record = (what: string) => {
      w.sets.push({ at: performance.now(), what, stack: stackFrames() })
      if (w.sets.length > 10) w.sets.shift()
    }
    // Who moves it: the instance-level setter sees every programmatic write.
    Object.defineProperty(el, 'scrollTop', {
      configurable: true,
      get() { return proto.get!.call(el) },
      set(v: number) {
        record(`scrollTop ${Math.round(proto.get!.call(el))}->${Math.round(v)} h=${el.scrollHeight}`)
        proto.set!.call(el, v)
      },
    })
    const origScrollTo = el.scrollTo.bind(el)
    el.scrollTo = ((...args: unknown[]) => {
      record(`scrollTo ${JSON.stringify(args)}`)
      return (origScrollTo as (...a: unknown[]) => void)(...args)
    }) as typeof el.scrollTo
    w.restore = () => {
      delete (el as unknown as Record<string, unknown>).scrollTop
      delete (el as unknown as Record<string, unknown>).scrollTo
    }
    const check = () => {
      const top = el.scrollTop
      const from = w.lastTop
      w.lastTop = top
      if (from - top >= JUMP_MIN_DROP && top <= TOP_ZONE && performance.now() - lastUserScroll > USER_SCROLL_MS) {
        report(w, 'jump-to-top', from, top)
      }
    }
    w.onScroll = check
    el.addEventListener('scroll', check, { passive: true })
    // Structure only (childList), never text: what was swapped in / out.
    w.mo = new MutationObserver((records) => {
      const at = performance.now()
      for (const m of records) {
        if (!m.addedNodes.length && !m.removedNodes.length) continue
        const depth = (() => { let d = 0; for (let n: Node | null = m.target; n && n !== el; n = n.parentNode) d++; return d })()
        w.muts.push({ at, what: `+${m.addedNodes.length}/-${m.removedNodes.length} d${depth} ${describe(m.target)}` })
      }
      while (w.muts.length > 25) w.muts.shift()
    })
    w.mo.observe(el, { childList: true, subtree: true })
    w.mountTimer = setTimeout(() => {
      if (!el.isConnected) return
      if (el.scrollTop <= TOP_ZONE && el.scrollHeight > el.clientHeight * 3 && performance.now() - lastUserScroll > MOUNT_SETTLE_MS) {
        report(w, 'mounted-at-top', el.scrollTop, el.scrollTop)
      }
    }, MOUNT_SETTLE_MS)
    watched.set(el, w)
  }

  function detach(w: Watched) {
    w.el.removeEventListener('scroll', w.onScroll)
    w.mo?.disconnect()
    clearTimeout(w.mountTimer)
    w.restore()
    watched.delete(w.el)
  }

  // Hidden windows deliver no scroll events: also compare on a slow tick.
  const tick = setInterval(() => { for (const w of watched.values()) w.onScroll() }, 500)

  watch(
    () => o.scrollers().filter((el): el is HTMLElement => !!el),
    (els) => {
      for (const w of [...watched.values()]) if (!els.includes(w.el)) detach(w)
      for (const el of els) if (!watched.has(el)) attach(el)
    },
    { immediate: true, flush: 'post' },
  )

  /** The jump guard caught (and is undoing) a jump: log what led to it. */
  function caught(info: Record<string, unknown>) {
    const w = [...watched.values()].find((x) => x.el.isConnected)
    if (!w) return
    note(`guard ${String(info.trigger)}`)
    report(w, 'guard-caught', Number(info.from), Number(info.to), { guard: info })
  }

  onBeforeUnmount(() => {
    clearInterval(tick)
    for (const w of [...watched.values()]) detach(w)
    for (const t of ['wheel', 'keydown', 'touchmove']) window.removeEventListener(t, onUserScroll, { capture: true })
    for (const t of ['pointerdown', 'click', 'focusin', 'focus', 'blur']) window.removeEventListener(t, onEvent, { capture: true })
    document.removeEventListener('visibilitychange', onVisibility)
  })

  return { caught }
}
