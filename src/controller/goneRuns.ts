/**
 * Runs the Host refused as unknown (`wrong_run`: deleted, or outside this
 * Controller's scope). Remembered per browser so a reconnect — or a reload that
 * restores the link's run as the landing — never asks for them again, which
 * would only be refused again on every reconnect.
 *
 * Run ids are UUIDs, so one list serves every Host. Storage can be missing
 * (private window, blocked site data): everything degrades to in-memory.
 */
const KEY = 'devdy.controller.goneRuns'
/** Oldest entries fall off past this many. */
const MAX = 200

let memory: string[] | null = null

function load(): string[] {
  if (memory) return memory
  let list: string[] = []
  try {
    const raw = localStorage.getItem(KEY)
    const parsed: unknown = raw ? JSON.parse(raw) : []
    if (Array.isArray(parsed)) list = parsed.filter((v): v is string => typeof v === 'string')
  } catch {
    /* unreadable: start empty */
  }
  memory = list
  return list
}

/** The Host does not have `runId`. */
export function isGoneRun(runId: string): boolean {
  return load().includes(runId)
}

/** Remember that the Host refused `runId` as unknown. */
export function markGoneRun(runId: string): void {
  const list = load()
  if (list.includes(runId)) return
  save([...list, runId].slice(-MAX))
}

/** The Host lists these runs again (another Host, or a scope that widened):
 * they are no longer gone. */
export function unmarkGoneRuns(runIds: readonly string[]): void {
  const list = load()
  if (!list.length) return
  const present = new Set(runIds)
  const next = list.filter((id) => !present.has(id))
  if (next.length !== list.length) save(next)
}

function save(list: string[]): void {
  memory = list
  try {
    localStorage.setItem(KEY, JSON.stringify(memory))
  } catch {
    /* storage unavailable: kept for this page only */
  }
}
