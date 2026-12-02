/**
 * Offline message queue for the Remote Controller (B6).
 *
 * Pure, Vue-free module: the queue logic is here; the Vue layer wraps it in a
 * reactive ref for display. Outbox entries are messages the user typed while
 * disconnected; they are auto-sent on reconnect (in order) and can be
 * cancelled before that happens.
 */
import type { CmdAttachment } from './protocol'

export interface OutboxEntry {
  id: string
  text: string
  mentions: string[]
  attachments: CmdAttachment[]
  queuedAt: number
}

let _seq = 0

export function createOutbox() {
  const _entries: OutboxEntry[] = []

  function enqueue(partial: Omit<OutboxEntry, 'id' | 'queuedAt'>): string {
    const id =
      typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
        ? crypto.randomUUID()
        : `outbox-${Date.now()}-${_seq++}`
    _entries.push({ ...partial, id, queuedAt: Date.now() })
    return id
  }

  function cancel(id: string): boolean {
    const idx = _entries.findIndex((e) => e.id === id)
    if (idx < 0) return false
    _entries.splice(idx, 1)
    return true
  }

  /** Remove and return ALL entries (call when connection is restored). */
  function drain(): OutboxEntry[] {
    return _entries.splice(0)
  }

  function size(): number {
    return _entries.length
  }

  /** Live reference to the internal array — reflects mutations immediately. */
  function peek(): readonly OutboxEntry[] {
    return _entries
  }

  return { enqueue, cancel, drain, size, peek }
}

export type Outbox = ReturnType<typeof createOutbox>
