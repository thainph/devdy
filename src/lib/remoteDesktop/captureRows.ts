// The Remote Control web RunPane's Slack / note / todo rows for the shared
// CapturePickerMenu and RunLinkedKindMenu: the Host's wire rows shaped like the
// desktop stores'. Pure (no Vue / `@/` runtime imports) so node:test runs it:
// src/lib/__tests__/captureRows.test.mjs.
import type { SlackThreadSummary } from '../../stores/slackThreads'
import type { RunLinkedItem } from '../sessionLinks'
import type { SlackFetchStatus } from '../slackTypes'

/** The Host's thread row (protocol `SlackThreadSummaryInfo`), as read here. */
export interface WireThread {
  id: string
  title: string
  title_custom?: boolean
  workspace: string | null
  channel: string | null
  preview: string
  fetch_status: string
  new_count: number
  reply_count: number
  updated_at: string
  project_id: string | null
  fetched_at: string | null
  thread_url?: string | null
  last_reply_at?: string | null
}

const STATUSES: readonly SlackFetchStatus[] = ['pending', 'fetching', 'translating', 'ready', 'error']

/** A wire thread as the desktop's `SlackThreadSummary` (what the Host does not
 * send — positions, Slack ids, files, warnings — left empty). */
export function toDesktopThread(w: WireThread): SlackThreadSummary {
  const status = STATUSES.includes(w.fetch_status as SlackFetchStatus) ? (w.fetch_status as SlackFetchStatus) : 'ready'
  return {
    id: w.id,
    title: w.title,
    titleCustom: !!w.title_custom,
    projectId: w.project_id,
    position: 0,
    createdAt: w.updated_at,
    updatedAt: w.updated_at,
    workspace: w.workspace,
    workspaceDomain: null,
    teamId: null,
    channel: w.channel,
    channelId: null,
    threadUrl: w.thread_url ?? null,
    threadTs: null,
    fetchStatus: status,
    fetchErrorCode: null,
    fetchError: null,
    fetchedAt: w.fetched_at,
    replyCount: w.reply_count,
    lastReplyTs: null,
    lastReplyAt: w.last_reply_at ?? null,
    newCount: w.new_count,
    warnings: [],
    legacy: false,
    fileCount: 0,
    preview: w.preview,
    linkedRunCount: 0,
  }
}

/** A note row of the picker (the Host's list carries a preview, not the body). */
export function toCaptureNote(n: { id: string; title: string; preview: string; project_id?: string | null; updated_at: string }) {
  return { id: n.id, title: n.title, content: n.preview, project_id: n.project_id ?? null, updated_at: n.updated_at }
}

/** A todo row of the picker. */
export function toCaptureTodo(x: { id: string; text: string; done: boolean; project_id?: string | null; created_at: string }) {
  return { id: x.id, text: x.text, done: x.done, project_id: x.project_id ?? null, created_at: x.created_at }
}

/** A linked note / todo of the Host's `run_links` as the desktop's `RunLinkedItem`. */
export function toRunLinkedItem(i: {
  kind: 'note' | 'todo'
  id: string
  title: string
  text: string
  done: boolean
  project_id: string | null
  linked_at: string
}): RunLinkedItem {
  return { kind: i.kind, id: i.id, title: i.title, text: i.text, done: i.done, projectId: i.project_id, linkedAt: i.linked_at }
}
