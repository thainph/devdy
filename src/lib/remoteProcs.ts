// Remote-process types and pure helpers for the Controller's Processes screen.
// No Vue / Tauri / `@/` imports — testable with `node --test`.

export type { ProcKind, ProcState } from './backgroundProcesses.ts'
export { formatRss, formatCpu } from './backgroundProcesses.ts'

/** One child process inside a [`RemoteProcEntry`]. */
export interface RemoteChildProc {
  pid: number
  ppid: number
  /** Redacted and truncated command line (≤ 200 chars). */
  command: string
  /** Percent of one core. */
  cpu: number
  rss_kb: number
  started_at?: string
  is_root: boolean
}

/** One non-infra background-process entry as the Controller sees it. */
export interface RemoteProcEntry {
  id: string
  label: string
  run_id?: string
  project_name?: string
  project_id?: string
  /** Root process pid. */
  pid?: number
  uptime_secs: number
  /** `"active"` | `"leftover"` | `"orphan"` */
  state: string
  /** Serialised ProcKind (snake_case). */
  kind: string
  /** Aggregate CPU (% per core, summed across child processes). */
  cpu: number
  /** Aggregate RSS in KiB. */
  rss_kb: number
  created_at: string
  ended_at?: string
  processes: RemoteChildProc[]
}

/** Filter tab for the processes screen. */
export type ProcFilter = 'active' | 'leftover' | 'orphan'

/** Filter `entries` to those matching `filter`. */
export function filterEntries(entries: RemoteProcEntry[], filter: ProcFilter): RemoteProcEntry[] {
  return entries.filter((e) => e.state === filter)
}

/** Sort by RSS descending (heaviest first). */
export function sortByRss(entries: RemoteProcEntry[]): RemoteProcEntry[] {
  return [...entries].sort((a, b) => b.rss_kb - a.rss_kb)
}

/** Sort by CPU descending (busiest first). */
export function sortByCpu(entries: RemoteProcEntry[]): RemoteProcEntry[] {
  return [...entries].sort((a, b) => b.cpu - a.cpu)
}

/** Sum of CPU across all entries. */
export function totalCpu(entries: RemoteProcEntry[]): number {
  return entries.reduce((s, e) => s + e.cpu, 0)
}

/** Sum of RSS (KiB) across all entries. */
export function totalRss(entries: RemoteProcEntry[]): number {
  return entries.reduce((s, e) => s + e.rss_kb, 0)
}

/** RSS used by leftover + orphan entries only. */
export function strayRss(entries: RemoteProcEntry[]): number {
  return entries.filter((e) => e.state !== 'active').reduce((s, e) => s + e.rss_kb, 0)
}

/** Count of leftover + orphan entries. */
export function strayCount(entries: RemoteProcEntry[]): number {
  return entries.filter((e) => e.state !== 'active').length
}

/** Counts per filter tab. */
export function tabCounts(entries: RemoteProcEntry[]): Record<ProcFilter, number> {
  const out: Record<ProcFilter, number> = { active: 0, leftover: 0, orphan: 0 }
  for (const e of entries) {
    if (e.state === 'active' || e.state === 'leftover' || e.state === 'orphan') {
      out[e.state as ProcFilter]++
    }
  }
  return out
}
