// Pure logic behind the Remote Controller's Notes list (mockup P22): the
// filter by last edit — the past 7 days · the past 30 days · all. Tauri- and
// i18n-free so node:test can run it.

export type NoteAge = 'week' | 'month' | 'all'
export const NOTE_AGES: readonly NoteAge[] = ['week', 'month', 'all']

const DAY_MS = 24 * 60 * 60 * 1000
const WINDOW_MS: Record<NoteAge, number> = { week: 7 * DAY_MS, month: 30 * DAY_MS, all: Number.POSITIVE_INFINITY }

export interface NoteAgeLike {
  updated_at: string
}

function editedWithin(note: NoteAgeLike, age: NoteAge, now: number): boolean {
  if (age === 'all') return true
  const at = Date.parse(note.updated_at)
  // An unreadable time only shows under All.
  return !Number.isNaN(at) && now - at <= WINDOW_MS[age]
}

/** The notes edited within the window, in the Host's order (newest first). */
export function notesIn<T extends NoteAgeLike>(notes: readonly T[], age: NoteAge, now: number): T[] {
  return notes.filter((n) => editedWithin(n, age, now))
}

/** How many notes each window holds (each window holds the shorter ones). */
export function noteAgeCounts(notes: readonly NoteAgeLike[], now: number): Record<NoteAge, number> {
  return {
    week: notesIn(notes, 'week', now).length,
    month: notesIn(notes, 'month', now).length,
    all: notes.length,
  }
}
