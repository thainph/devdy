// The Remote Control phone's Slack screens (P23), the pure half: the list's
// three-way filter (New · Waiting on you · All), a row's last line, and a
// thread's message rows — Slack-style grouping of one sender's consecutive
// messages, day separators and the red "New" divider — plus the mrkdwn context
// that turns `<@U…>` / `<#C…>` into names.
//
// Pure module (relative imports only): unit-tested with `node --test`.
import type { MrkdwnContext } from './slackMrkdwnCore.ts'

// ── List ────────────────────────────────────────────────────────────────────

export type SlackFilter = 'new' | 'waiting' | 'all'
export const SLACK_FILTERS: readonly SlackFilter[] = ['new', 'waiting', 'all']

/** The fields of a thread row the list logic reads. */
export interface SlackRowFields {
  id: string
  new_count: number
  project_id: string | null
  updated_at: string
  last_reply_at: string | null
  last_by_me: boolean | null
}

/** The newest message is someone else's (unknown — no Slack identity — is not). */
export function isWaitingOnYou(t: Pick<SlackRowFields, 'last_by_me'>): boolean {
  return t.last_by_me === false
}

export function matchesSlackFilter(t: SlackRowFields, filter: SlackFilter): boolean {
  if (filter === 'new') return t.new_count > 0
  if (filter === 'waiting') return isWaitingOnYou(t)
  return true
}

function inProject(t: SlackRowFields, projectId: string | null): boolean {
  return projectId === null || t.project_id === projectId
}

function activityAt(t: SlackRowFields): number {
  const at = Date.parse(t.last_reply_at ?? t.updated_at)
  return Number.isNaN(at) ? 0 : at
}

/** The rows a filter shows within a project scope (null = all), newest activity first. */
export function filterSlackThreads<T extends SlackRowFields>(
  threads: readonly T[],
  filter: SlackFilter,
  projectId: string | null,
): T[] {
  return threads
    .filter((t) => inProject(t, projectId) && matchesSlackFilter(t, filter))
    .sort((a, b) => activityAt(b) - activityAt(a))
}

/** How many rows each filter would show within the scope. */
export function slackFilterCounts(
  threads: readonly SlackRowFields[],
  projectId: string | null,
): Record<SlackFilter, number> {
  const scoped = threads.filter((t) => inProject(t, projectId))
  return {
    new: scoped.filter((t) => matchesSlackFilter(t, 'new')).length,
    waiting: scoped.filter((t) => matchesSlackFilter(t, 'waiting')).length,
    all: scoped.length,
  }
}

/**
 * A row's last line: `Author: text`, the user's own message as `you`. Falls
 * back to the thread preview (an older Host sends no last message).
 */
export function slackLastLine(
  t: { last_author: string | null; last_text: string | null; last_by_me: boolean | null; preview: string },
  you: string,
): { author: string | null; text: string } {
  if (t.last_text === null) return { author: null, text: t.preview }
  return { author: t.last_by_me ? you : t.last_author, text: t.last_text }
}

// ── Thread ──────────────────────────────────────────────────────────────────

/** Consecutive messages of one sender within this window share one header. */
export const GROUP_WINDOW_MS = 5 * 60 * 1000

/** The fields of a message the row logic reads. */
export interface SlackRowMessage {
  ts: string
  author_name: string
  posted_at: string
  user_id: string | null
  is_bot: boolean
  subtype: string | null
}

export type SlackThreadRow<M> =
  | { kind: 'day'; key: string; ymd: string }
  | { kind: 'new'; key: string }
  | { kind: 'message'; key: string; message: M; continued: boolean }

/** Local `YYYY-MM-DD` of an ISO time ('' when unparsable). */
export function localYmdOf(iso: string): string {
  const d = new Date(iso)
  if (Number.isNaN(d.getTime())) return ''
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`
}

function senderKey(m: SlackRowMessage): string {
  return m.user_id ?? (m.is_bot ? `bot:${m.author_name}` : `name:${m.author_name}`)
}

export function isDeletedMessage(m: Pick<SlackRowMessage, 'subtype'>): boolean {
  return m.subtype === 'tombstone'
}

/**
 * Messages (oldest first) as rows: a day separator whenever the local day
 * changes, the "New" divider before the last `newCount` messages, and
 * `continued` for a message by the previous one's sender ≤ 5 minutes later —
 * never across a separator or the divider, and never for a deleted message.
 */
export function buildSlackThreadRows<M extends SlackRowMessage>(
  messages: readonly M[],
  newCount: number,
): SlackThreadRow<M>[] {
  const rows: SlackThreadRow<M>[] = []
  const firstNew = newCount > 0 ? Math.max(0, messages.length - newCount) : -1
  let prev: M | null = null
  let lastDay: string | null = null
  messages.forEach((m, i) => {
    let broke = false
    const ymd = localYmdOf(m.posted_at)
    if (ymd !== lastDay) {
      rows.push({ kind: 'day', key: `day:${ymd}:${m.ts}`, ymd })
      lastDay = ymd
      broke = true
    }
    if (i === firstNew) {
      rows.push({ kind: 'new', key: `new:${m.ts}` })
      broke = true
    }
    const gap = prev ? Date.parse(m.posted_at) - Date.parse(prev.posted_at) : Infinity
    const continued =
      !broke &&
      prev !== null &&
      !isDeletedMessage(m) &&
      !isDeletedMessage(prev) &&
      senderKey(prev) === senderKey(m) &&
      gap >= 0 &&
      gap <= GROUP_WINDOW_MS
    rows.push({ kind: 'message', key: m.ts, message: m, continued })
    prev = m
  })
  return rows
}

/** `today` / `yesterday` for a separator's day, null for any other day. */
export function relativeDay(ymd: string, now: Date = new Date()): 'today' | 'yesterday' | null {
  const today = localYmdOf(now.toISOString())
  if (ymd === today) return 'today'
  const y = new Date(now)
  y.setDate(y.getDate() - 1)
  return ymd === localYmdOf(y.toISOString()) ? 'yesterday' : null
}

/** The workspace host of a thread link (`<team>.slack.com`), for `#channel` links. */
export function workspaceDomainOf(threadUrl: string | null): string | null {
  if (!threadUrl) return null
  const m = /^https:\/\/([a-z0-9-]+(?:\.enterprise)?\.slack\.com)\//i.exec(threadUrl)
  return m ? m[1].toLowerCase() : null
}

/** What the mrkdwn renderer needs to show `<@U…>` and `<#C…>` as names. */
export function slackMrkdwnContext(detail: {
  users: Record<string, { name: string; real_name: string | null }>
  channels: Record<string, string>
  thread_url: string | null
}): MrkdwnContext {
  const users: MrkdwnContext['users'] = {}
  for (const [id, u] of Object.entries(detail.users)) users[id] = { displayName: u.name, realName: u.real_name }
  return { users, channels: { ...detail.channels }, workspaceDomain: workspaceDomainOf(detail.thread_url) }
}

/** Only an https link may be opened from a phone row / file card. */
export function isOpenableSlackUrl(url: string | null): url is string {
  return !!url && /^https:\/\//i.test(url)
}
