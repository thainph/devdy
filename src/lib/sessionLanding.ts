// Where a session opens: at its newest output, unless the reader left it a
// moment ago, mid-way, and nothing came in since — then back where they were.
// Shared by the desktop RunView and the web RunPane (see useScrollMemory).
//
// Tests: src/lib/__tests__/sessionLanding.test.mjs
import type { StreamEntry } from './streamEvents'

/** How long after leaving a session its reading position is still offered. */
export const RETURN_WINDOW_MS = 30 * 60 * 1000

/** Entries the tail mark looks at, so a repeated "ok" / "Done." still differs. */
const MARK_ENTRIES = 5
const MARK_TEXT = 80

/**
 * Identifies the end of a conversation: the same mark on reopening means no new
 * content. Only prompts, answers and tool calls count, and no timestamps: the
 * rest differs between a live stream and the same turn re-read from its log.
 * Null when there is nothing to mark.
 */
export function tailMark(entries: readonly StreamEntry[]): string | null {
  const parts: string[] = []
  for (let i = entries.length - 1; i >= 0 && parts.length < MARK_ENTRIES; i--) {
    const e = entries[i]
    if (e.kind === 'tool') parts.push(`tool:${e.id}`)
    else if (e.kind === 'user' || e.kind === 'text') {
      const text = e.text.trim()
      if (text || e.kind === 'user') parts.push(`${e.kind}:${text.slice(-MARK_TEXT)}`)
    }
  }
  return parts.length ? parts.join('\n') : null
}

export interface LandingInput {
  /** When the reader left the session (epoch ms). */
  leftAt: number
  /** Tail mark when they left, and now. */
  leftTail: string | null | undefined
  tail: string | null
  /** The session waits for a permission or an answer. */
  waiting: boolean
  now: number
}

/** Whether to go back to the remembered position rather than to the newest output. */
export function shouldReturn(i: LandingInput): boolean {
  if (i.waiting) return false
  if (i.now - i.leftAt > RETURN_WINDOW_MS) return false
  return !!i.leftTail && i.leftTail === i.tail
}
