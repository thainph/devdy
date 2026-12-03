// Pure logic behind the Remote Controller's "Done · Undo" toast: a todo ticked
// done stays on screen (dimmed, struck through) for a few seconds before the
// toggle is actually sent, so a mis-tap can be undone without a round-trip.
// Tauri- and i18n-free so node:test can run it; timers are injectable.

/** How long a ticked todo waits before it is sent as done. */
export const TODO_UNDO_MS = 4_000

export interface PendingDone {
  id: string
  title: string
}

export interface DoneQueueOptions {
  delayMs?: number
  /** Send the toggle for real. */
  commit: (id: string) => void
  /** The pending todo changed (null = none): drives the toast and the row. */
  onChange?: (pending: PendingDone | null) => void
  setTimer?: (fn: () => void, ms: number) => unknown
  clearTimer?: (handle: unknown) => void
}

export interface DoneQueue {
  /** Tick a todo done: it is committed after the delay unless undone. A todo
   * already pending is committed right away (one toast at a time). */
  mark: (item: PendingDone) => void
  /** Drop the pending todo without sending anything; returns its id. */
  undo: () => string | null
  /** Commit the pending todo now (toast closed, screen left). */
  flush: () => void
  current: () => PendingDone | null
}

export function createDoneQueue(opts: DoneQueueOptions): DoneQueue {
  const delay = opts.delayMs ?? TODO_UNDO_MS
  const setTimer = opts.setTimer ?? ((fn, ms) => setTimeout(fn, ms))
  const clearTimer = opts.clearTimer ?? ((h) => clearTimeout(h as ReturnType<typeof setTimeout>))
  let pending: PendingDone | null = null
  let timer: unknown = null

  function settle(next: PendingDone | null): PendingDone | null {
    const prev = pending
    if (timer !== null) clearTimer(timer)
    timer = null
    pending = next
    return prev
  }

  function flush(): void {
    const prev = settle(null)
    if (!prev) return
    opts.commit(prev.id)
    opts.onChange?.(null)
  }

  return {
    mark(item) {
      if (pending?.id === item.id) return
      const prev = settle(null)
      if (prev) opts.commit(prev.id)
      pending = item
      timer = setTimer(flush, delay)
      opts.onChange?.(item)
    },
    undo() {
      const prev = settle(null)
      if (prev) opts.onChange?.(null)
      return prev?.id ?? null
    },
    flush,
    current: () => pending,
  }
}

// ── Delivering the Done ─────────────────────────────────────────────────────

interface TodoDoneState {
  id: string
  done: boolean
}

/** Send a Done only while the list still shows the todo open: `todo_toggle`
 * flips it, so one completed (or deleted) elsewhere meanwhile must be left alone. */
export function shouldSendDone(todos: readonly TodoDoneState[] | null, id: string): boolean {
  return !!todos?.some((t) => t.id === id && !t.done)
}

/** A send that never reached the Host (offline, link dropped): hold it and
 * retry once the Host is back, rather than give the tick up. */
export function isRetryableSendFailure(code: string | null): boolean {
  return code === 'not_connected' || code === 'connection_lost'
}

/** Held Dones against a fresh list from the Host: resend the ones still open,
 * drop the ones done or gone. */
export function planDoneRetries(
  todos: readonly TodoDoneState[],
  held: Iterable<string>,
): { send: string[]; drop: string[] } {
  const send: string[] = []
  const drop: string[] = []
  for (const id of held) (shouldSendDone(todos, id) ? send : drop).push(id)
  return { send, drop }
}

/** The list as shown: held Dones stay ticked until they are delivered. */
export function overlayDone<T extends TodoDoneState>(todos: T[], held: ReadonlySet<string>): T[] {
  if (!held.size) return todos
  return todos.map((t) => (held.has(t.id) && !t.done ? { ...t, done: true } : t))
}
