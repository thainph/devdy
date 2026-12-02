/**
 * Offline message queue for the Remote Controller (B6).
 *
 * Pure, Vue-free module: the queue logic is here; the Vue layer wraps it in a
 * reactive ref for display. Outbox entries are messages the user typed while
 * disconnected. Each belongs to the run it was typed in and is only ever sent
 * to that run, one at a time and in order, on reconnect. An entry whose run is
 * no longer known is kept (`orphaned`) for the user to see, never sent
 * elsewhere; it goes back to `queued` if the run turns up again.
 *
 * Its `id` doubles as the turn's `client_msg_id`, so a re-send after a lost ack
 * is acknowledged by the Host without being delivered twice.
 */
import type { CmdAttachment } from './protocol'

export type OutboxStatus = 'queued' | 'sending' | 'orphaned'

export interface OutboxEntry {
  id: string
  runId: string
  text: string
  mentions: string[]
  attachments: CmdAttachment[]
  queuedAt: number
  status: OutboxStatus
}

let _seq = 0

export function createOutbox() {
  const _entries: OutboxEntry[] = []

  function enqueue(partial: Omit<OutboxEntry, 'id' | 'queuedAt' | 'status'>): string {
    const id =
      typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
        ? crypto.randomUUID()
        : `outbox-${Date.now()}-${_seq++}`
    _entries.push({ ...partial, id, queuedAt: Date.now(), status: 'queued' })
    return id
  }

  /** Drop an entry the user gave up on. One already in flight cannot be. */
  function cancel(id: string): boolean {
    const idx = _entries.findIndex((e) => e.id === id)
    if (idx < 0 || _entries[idx].status === 'sending') return false
    _entries.splice(idx, 1)
    return true
  }

  /** The entries queued for `runId`, oldest first. */
  function forRun(runId: string): OutboxEntry[] {
    return _entries.filter((e) => e.runId === runId)
  }

  /** The runs with an entry waiting to be sent. */
  function runIds(): string[] {
    return [...new Set(_entries.filter((e) => e.status === 'queued').map((e) => e.runId))]
  }

  /** The run's next entry to send, or null while one is in flight (strict order). */
  function next(runId: string): OutboxEntry | null {
    for (const e of _entries) {
      if (e.runId !== runId || e.status === 'orphaned') continue
      return e.status === 'queued' ? e : null
    }
    return null
  }

  function markSending(id: string): void {
    const e = _entries.find((x) => x.id === id)
    if (e) e.status = 'sending'
  }

  /** The Host accepted it: drop it. A no-op for an entry already gone (an ack
   * arriving after a re-send was already acknowledged). */
  function delivered(id: string): boolean {
    const idx = _entries.findIndex((e) => e.id === id)
    if (idx < 0) return false
    _entries.splice(idx, 1)
    return true
  }

  /** It was not delivered (connection lost, refused): back in the queue, same place. */
  function requeue(id: string): void {
    const e = _entries.find((x) => x.id === id)
    if (e && e.status === 'sending') e.status = 'queued'
  }

  /** Re-check every waiting entry's run: unknown → `orphaned`, known again →
   * `queued`. Returns how many entries were newly orphaned. */
  function reconcile(isKnownRun: (runId: string) => boolean): number {
    let orphaned = 0
    for (const e of _entries) {
      if (e.status === 'sending') continue
      const known = isKnownRun(e.runId)
      if (!known && e.status === 'queued') {
        e.status = 'orphaned'
        orphaned++
      } else if (known && e.status === 'orphaned') {
        e.status = 'queued'
      }
    }
    return orphaned
  }

  function size(): number {
    return _entries.length
  }

  /** Live reference to the internal array — reflects mutations immediately. */
  function peek(): readonly OutboxEntry[] {
    return _entries
  }

  return { enqueue, cancel, forRun, runIds, next, markSending, delivered, requeue, reconcile, size, peek }
}

export type Outbox = ReturnType<typeof createOutbox>
