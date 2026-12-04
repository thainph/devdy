// Where the Dashboard History (`HistoryPanel.vue`) reads and writes runs: the
// desktop's Tauri commands (`list_run_history`, `mark_all_runs_seen`,
// `mark_runs_unread`, the `runs:list_changed` event), or the Remote Control
// web layout's Host actions (`run_history_list`, `runs_mark_all_seen`,
// `runs_mark_unread`, the `run_list` push). Pure types: no Vue, no Tauri.
import type { HistoryRun } from '../runHistory'

export interface HistoryPageQuery {
  /** Name search; null = none. */
  query: string | null
  unreadOnly: boolean
  /** The last row of the previous page; null = from the newest. */
  before: HistoryRun | null
  limit: number
}

export interface HistorySource {
  fetchPage(q: HistoryPageQuery): Promise<HistoryRun[]>
  /** Mark every unread run read (only the search's matches when given); the ids it changed. */
  markAllSeen(query: string | null): Promise<string[]>
  /** Undo of mark-all-read. */
  markUnread(runIds: string[]): Promise<void>
  /** Call `cb` when the runs change elsewhere; resolves to the unsubscribe. */
  onChanged(cb: () => void): Promise<() => void> | (() => void)
}
