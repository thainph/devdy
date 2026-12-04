// What the Remote Control web PR Inbox / GitHub Mentions panes show, decided
// the way the desktop screens (views/PrInboxView, views/GithubMentionsView)
// decide it: the card menu's rows, the header count, the "+ Todo" prefill and
// the view preferences the browser keeps. Pure: no Vue, no Tauri, no stores —
// node:test runs it.
import type { PrInboxItem } from '@/stores/prInbox'
import { PR_GROUP_BY_OPTIONS, type PrGroupBy } from '../prInboxGrouping.ts'
import { canReReview, normalizeLogin, sanitizeBotLogins, sanitizeFilters, type PrFilters } from '../prInboxFilters.ts'
import {
  categoryOf,
  MENTION_CATEGORIES,
  MENTION_GROUP_BYS,
  sanitizeFilters as sanitizeMentionFilters,
  type MentionCategory,
  type MentionFilters,
  type MentionGroupBy,
  type MentionItem,
} from '../githubMentions.ts'

// ── PR card menu ─────────────────────────────────────────────────────────────

export interface PrMenuModel {
  /** "Review again": only for a linked review; disabled while it runs or starts. */
  reReview: 'hidden' | 'enabled' | 'disabled'
  /** "Add to devdy" (opens Projects) for a PR whose repo no project has. */
  addToDevdy: boolean
  /** The bot row: undo a login the user marked, mark one, or GitHub's own flag. */
  bot: 'unmark' | 'mark' | 'detected'
}

export function prMenuModel(
  item: PrInboxItem,
  opts: { runStatus: string | null; reviewing: boolean; botLogins: readonly string[] },
): PrMenuModel {
  const reReview = !(item.existing_run_id && item.mapped)
    ? 'hidden'
    : canReReview(item, opts.runStatus, opts.reviewing) ? 'enabled' : 'disabled'
  const bot = opts.botLogins.includes(normalizeLogin(item.author_login))
    ? 'unmark'
    : item.author_is_bot ? 'detected' : 'mark'
  return { reReview, addToDevdy: !item.mapped, bot }
}

/** The page header count: all PRs, or `visible / total` while some are filtered or hidden. */
export function prHeaderCount(visible: number, total: number): { count: number | string | null; partial: boolean } {
  if (total === 0) return { count: null, partial: false }
  return visible < total ? { count: `${visible} / ${total}`, partial: true } : { count: total, partial: false }
}

/** Refusal codes that mean the link to the Host is down, not that this PR was refused. */
const CONNECTION_FAILURES = ['not_connected', 'connection_lost', 'disconnected']

/** Whether a refused review's code means the connection dropped. */
export function isConnectionFailure(code: string | null | undefined): boolean {
  return !!code && CONNECTION_FAILURES.includes(code)
}

/**
 * What "AI review all" does before its next PR: carry on, stop quietly (the
 * pane closed), or stop with one summary error (the link to the Host is
 * down — before sending, or the last start failed for that reason).
 */
export function bulkNextStep(opts: {
  cancelled: boolean
  connected: boolean
  lastFailure: string | null
}): 'continue' | 'cancelled' | 'disconnected' {
  if (opts.cancelled) return 'cancelled'
  if (!opts.connected || isConnectionFailure(opts.lastFailure)) return 'disconnected'
  return 'continue'
}

// ── Mention card menu ────────────────────────────────────────────────────────

export interface MentionMenuModel {
  markRead: boolean
  addTodo: boolean
  /** "Move to …" tabs (a mention answered on GitHub stays in Done). */
  moves: MentionCategory[]
  /** "Sort automatically": the user moved it by hand. */
  autoSort: boolean
  /** "Not interested in this thread / repo". */
  mute: boolean
}

/** The desktop menu's rows; `hostActions` = the Host has mark read / move /
 * mute (`mention_actions`), `canTodo` = it takes todos (`data`). */
export function mentionMenuModel(
  item: MentionItem,
  opts: { hostActions: boolean; canTodo: boolean },
): MentionMenuModel {
  const moves = opts.hostActions && !item.answered ? MENTION_CATEGORIES.filter(c => c !== categoryOf(item)) : []
  return {
    markRead: opts.hostActions && item.unread,
    addTodo: opts.canTodo && categoryOf(item) !== 'done',
    moves,
    autoSort: moves.length > 0 && item.category_source === 'user',
    mute: opts.hostActions,
  }
}

/** `owner/repo#N`, `owner/repo · Discussion` or `owner/repo`, for the todo text. */
export function mentionRef(item: Pick<MentionItem, 'owner' | 'repo' | 'kind' | 'number'>): string {
  const repo = `${item.owner}/${item.repo}`
  if (item.kind === 'Discussion') return `${repo} · Discussion`
  return item.number !== null ? `${repo}#${item.number}` : repo
}

// ── View preferences (the browser keeps them, like the desktop's localStorage) ──

export type PrDensity = 'comfortable' | 'compact'

export interface PrViewPrefs {
  groupBy: PrGroupBy
  density: PrDensity
  hideBots: boolean
  hideReviewedElsewhere: boolean
  filters: PrFilters
  botLogins: string[]
  collapsed: Record<string, boolean>
}

export interface MentionViewPrefs {
  groupBy: MentionGroupBy
  tab: MentionCategory
  filters: MentionFilters
}

function record(raw: unknown): Record<string, unknown> {
  return raw && typeof raw === 'object' && !Array.isArray(raw) ? (raw as Record<string, unknown>) : {}
}

/** Stored PR view prefs, each value checked; the desktop's defaults otherwise. */
export function readPrPrefs(raw: unknown): PrViewPrefs {
  const o = record(raw)
  const collapsed: Record<string, boolean> = {}
  for (const [key, value] of Object.entries(record(o.collapsed))) {
    if (typeof value === 'boolean') collapsed[key] = value
  }
  return {
    groupBy: (PR_GROUP_BY_OPTIONS as readonly unknown[]).includes(o.groupBy) ? (o.groupBy as PrGroupBy) : 'project',
    density: o.density === 'compact' ? 'compact' : 'comfortable',
    hideBots: o.hideBots !== false,
    hideReviewedElsewhere: o.hideReviewedElsewhere !== false,
    filters: sanitizeFilters(o.filters),
    botLogins: sanitizeBotLogins(o.botLogins),
    collapsed,
  }
}

/** Stored mention view prefs, each value checked; the desktop's defaults otherwise. */
export function readMentionPrefs(raw: unknown): MentionViewPrefs {
  const o = record(raw)
  return {
    groupBy: (MENTION_GROUP_BYS as unknown[]).includes(o.groupBy) ? (o.groupBy as MentionGroupBy) : 'project',
    tab: (MENTION_CATEGORIES as unknown[]).includes(o.tab) ? (o.tab as MentionCategory) : 'reply',
    filters: sanitizeMentionFilters(o.filters),
  }
}
