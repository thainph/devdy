/**
 * The web desktop layout's Messages panel over the Host's whole-session prompt
 * index (host feature `prompt_index`), mirroring RunView's `navTurns` /
 * `loadedTurnOffset` / `jumpToSessionTurn`: the list names every prompt of the
 * session, the transcript holds a window of it (the latest, or one opened in
 * the middle of the log), and a prompt outside that window is opened at its
 * record's byte offset.
 */

/** One prompt as the index lists it (`PromptIndexEntryInfo`). */
export interface IndexedPrompt {
  offset: number
  text: string
  ts: number | null
}

/** A row of the Messages panel. */
export interface NavTurn {
  label: string
  ts?: number
  /** The prompt's record in the log, when the index named it. */
  offset?: number
}

/** A window's prompts, as positions in the whole-session list. */
export interface LoadedRange {
  /** Session index of the window's first prompt. */
  offset: number
  /** Prompts the window holds. */
  count: number
}

/** How many indexed prompts start before `start` (the window's first byte):
 * the session index of the window's first prompt. Prompts are oldest first. */
export function promptsBefore(prompts: readonly { offset: number }[], start: number): number {
  let lo = 0
  let hi = prompts.length
  while (lo < hi) {
    const mid = (lo + hi) >> 1
    if (prompts[mid].offset < start) lo = mid + 1
    else hi = mid
  }
  return lo
}

/**
 * Session index of the first loaded prompt: counted from the index when the
 * window's start is known, else the loaded prompts are taken as the tail of
 * the list (RunView's suffix rule).
 */
export function loadedOffset(prompts: readonly IndexedPrompt[] | null, start: number | null, loaded: number): number {
  if (!prompts) return 0
  if (start !== null) return promptsBefore(prompts, start)
  return Math.max(0, prompts.length - loaded)
}

/**
 * The Messages panel's rows: every indexed prompt, then the loaded ones the
 * index does not have yet (sent since it was read). Without an index (an
 * older Host) the loaded prompts alone.
 */
export function sessionNavTurns(
  prompts: readonly IndexedPrompt[] | null,
  loaded: readonly NavTurn[],
  offset: number,
  label: (text: string) => string,
): NavTurn[] {
  if (!prompts) return [...loaded]
  const out: NavTurn[] = prompts.map((p) => ({
    label: label(p.text),
    ...(p.ts !== null ? { ts: p.ts } : {}),
    offset: p.offset,
  }))
  for (let i = Math.max(0, prompts.length - offset); i < loaded.length; i++) out.push(loaded[i])
  return out
}

/** Where prompt `seq` is: in the shown window, in the latest window (while a
 * mid-log one is shown), or to be opened at its record. */
export type PromptTarget =
  | { kind: 'shown'; local: number }
  | { kind: 'latest'; local: number }
  | { kind: 'open'; offset: number }
  | null

export function locatePrompt(
  seq: number,
  turns: readonly NavTurn[],
  shown: LoadedRange,
  latest: LoadedRange | null,
): PromptTarget {
  if (seq < 0 || seq >= turns.length) return null
  if (seq >= shown.offset && seq < shown.offset + shown.count) return { kind: 'shown', local: seq - shown.offset }
  if (latest && seq >= latest.offset && seq < latest.offset + latest.count) {
    return { kind: 'latest', local: seq - latest.offset }
  }
  const offset = turns[seq]?.offset
  return typeof offset === 'number' ? { kind: 'open', offset } : null
}

/** ⌘⌥↑ from `cur` (-1: above the window's first prompt). */
export function prevPromptTarget(cur: number, shownOffset: number): number {
  return cur < 0 ? shownOffset - 1 : cur - 1
}

/** ⌘⌥↓ from `cur` (-1: above the window's first prompt). */
export function nextPromptTarget(cur: number, shownOffset: number): number {
  return cur < 0 ? shownOffset : cur + 1
}
