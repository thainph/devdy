/**
 * The browser tab's title and favicon badge for the Remote Control desktop
 * layout, so a glance at the tab strip (or a pinned tab's icon) tells whether
 * something waits for approval. One state shows, by priority: offline, then
 * prompts waiting, then sessions running, then idle (the open tab's name).
 */

export type TabStatusKind = 'offline' | 'pending' | 'running' | 'idle'

export interface TabStatusInput {
  /** The footer dot's tone: only 'down' counts as offline (a reconnect blip
   * stays on the previous state rather than flapping the title). */
  connection: 'ok' | 'wait' | 'down'
  /** Prompts waiting across every run. */
  pending: number
  /** Names of the projects with prompts waiting, oldest prompt first, unique. */
  pendingProjects: readonly string[]
  /** Sessions running. */
  running: number
  /** The open tab's name, for the idle title; null when there is none. */
  label: string | null
}

export interface TabStatus {
  kind: TabStatusKind
  /** Prompts waiting (pending) or sessions running (running); 0 otherwise. */
  count: number
  /** The oldest prompt's project (pending only). */
  project: string | null
  /** How many other projects also wait (pending only). */
  more: number
  label: string | null
}

export function tabStatus(input: TabStatusInput): TabStatus {
  const base = { count: 0, project: null, more: 0, label: input.label }
  if (input.connection === 'down') return { ...base, kind: 'offline' }
  if (input.pending > 0) {
    const [project = null, ...rest] = input.pendingProjects
    return { ...base, kind: 'pending', count: input.pending, project, more: rest.length }
  }
  if (input.running > 0) return { ...base, kind: 'running', count: input.running }
  return { ...base, kind: 'idle' }
}

export type Translate = (key: string, params?: Record<string, unknown>) => string

const K = 'remoteDesktop.tabTitle'

/** The tab title for a status; `alert` is the blink frame shown in place of
 * the pending title while a new prompt waits in a hidden tab. */
export function tabTitle(s: TabStatus, t: Translate, alert = false): string {
  switch (s.kind) {
    case 'offline':
      return t(`${K}.offline`)
    case 'pending':
      if (alert) return t(`${K}.alert`)
      if (!s.project) return t(`${K}.pendingBare`, { count: s.count })
      return s.more > 0
        ? t(`${K}.pendingMore`, { count: s.count, project: s.project, more: s.more })
        : t(`${K}.pending`, { count: s.count, project: s.project })
    case 'running':
      return t(`${K}.running`, { count: s.count })
    default:
      return s.label ? t(`${K}.idle`, { label: s.label }) : t(`${K}.idleBare`)
  }
}

/** The favicon badge: a red count while prompts wait (9+ past nine), a blue dot
 * while sessions run, a greyed icon offline, none when idle. */
export type FaviconBadge =
  | { tone: 'red'; text: string }
  | { tone: 'blue' }
  | { tone: 'off' }
  | { tone: 'none' }

export function faviconBadge(s: TabStatus): FaviconBadge {
  switch (s.kind) {
    case 'offline':
      return { tone: 'off' }
    case 'pending':
      return { tone: 'red', text: s.count > 9 ? '9+' : String(s.count) }
    case 'running':
      return { tone: 'blue' }
    default:
      return { tone: 'none' }
  }
}

/** Whether `next` holds a prompt id that `prev` did not (a new prompt arrived,
 * which starts the blink); prompts merely answered never do. */
export function hasNewIds(prev: ReadonlySet<string>, next: Iterable<string>): boolean {
  for (const id of next) if (!prev.has(id)) return true
  return false
}
