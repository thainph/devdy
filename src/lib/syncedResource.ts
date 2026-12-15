// A backend value the UI edits optimistically (no Vue / Tauri in here).
//
// - Writes go out one at a time, in the order they were made.
// - What the UI shows is always the last value the backend confirmed plus the
//   writes still on their way. A failed write just drops out, so the UI falls
//   back to what is really stored, never to another guess.
// - A read is dropped when a newer one already landed, or when a write went out
//   or settled while it ran (it may hold the value from before it); in that case
//   the value is read again once the writes are done.

export interface SyncedResource<T> {
  /** Read the value again. Rejects when that fails, unless a newer read already landed. */
  load(): Promise<void>
  /** Show `apply(value)` now, then send it. Rejects with the send's error. */
  write(apply: (value: T) => T, send: () => Promise<unknown>): Promise<void>
}

export function createSyncedResource<T>(
  read: () => Promise<T>,
  /** Gets the value to show after every change. */
  onValue: (value: T) => void,
): SyncedResource<T> {
  let confirmed: { value: T } | null = null
  let pending: { apply: (value: T) => T }[] = []
  let tail: Promise<unknown> = Promise.resolve()
  let lastRead = 0
  let landedRead = 0
  /** Moves whenever a write goes out or settles. */
  let writeEpoch = 0
  let rereadWhenIdle = false

  function publish() {
    if (confirmed) onValue(pending.reduce((v, op) => op.apply(v), confirmed.value))
  }

  async function load(): Promise<void> {
    const ticket = ++lastRead
    const epoch = writeEpoch
    let value: T
    try {
      value = await read()
    } catch (e) {
      if (ticket < landedRead) return
      throw e
    }
    if (ticket < landedRead) return
    if (pending.length > 0 || epoch !== writeEpoch) {
      if (pending.length > 0) rereadWhenIdle = true
      else await load()
      return
    }
    landedRead = ticket
    confirmed = { value }
    publish()
  }

  function write(apply: (value: T) => T, send: () => Promise<unknown>): Promise<void> {
    const op = { apply }
    pending.push(op)
    writeEpoch++
    publish()
    const settle = (ok: boolean) => {
      if (ok && confirmed) confirmed = { value: apply(confirmed.value) }
      pending = pending.filter((o) => o !== op)
      writeEpoch++
      publish()
      // A refused write means the backend knows something the UI does not.
      if (!ok) rereadWhenIdle = true
      if (pending.length === 0 && rereadWhenIdle) {
        rereadWhenIdle = false
        void load().catch(() => { /* the confirmed value stays */ })
      }
    }
    const done = tail.then(send).then(
      () => settle(true),
      (e) => {
        settle(false)
        throw e
      },
    )
    tail = done.catch(() => {})
    return done
  }

  return { load, write }
}
