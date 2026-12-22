// "My PRs" (open PRs the user authored): types shared by the desktop PR Inbox
// and the Remote Control web client, plus the pure helpers both use. Mirrors
// src-tauri/src/my_prs/types.rs. Free of Vue and Tauri.

export type MyPrGroup = 'action' | 'ready' | 'waiting' | 'draft'

export type MyPrReviewState = 'approved' | 'approved_stale' | 'changes_requested' | 'commented' | 'pending'

export interface MyPrReviewer {
  /** Login, or `org/slug` for a team. */
  login: string
  kind: 'user' | 'team'
  avatar_url: string | null
  is_bot: boolean
  state: MyPrReviewState
  submitted_at: string | null
}

/** An unresolved review thread. */
export interface MyPrThread {
  author: string
  /** Only bots took part. */
  is_bot: boolean
  path: string | null
  line: number | null
  body: string
  created_at: string
  url: string | null
}

/** The latest response from another person (never a bot or the user). */
export interface MyPrActivity {
  author: string
  kind: 'approved' | 'changes_requested' | 'commented'
  /** Empty for a review without text. */
  body: string
  at: string
}

export interface MyPrItem {
  /** `owner/repo#number`, lowercased. */
  key: string
  owner: string
  repo: string
  number: number
  title: string
  html_url: string
  draft: boolean
  created_at: string | null
  updated_at: string
  account_label: string
  /** GitHub account the PR was read with (older Hosts don't send it). */
  account_id?: string | null
  project_name: string | null
  group: MyPrGroup
  review_decision: string | null
  ci_state: string | null
  conflict: boolean
  reviewers: MyPrReviewer[]
  /** Newest first, capped by the backend. */
  threads: MyPrThread[]
  /** Unresolved threads a person took part in and the user did not answer last (may exceed `threads`). */
  unresolved_count: number
  bot_comment_count: number
  last_activity: MyPrActivity | null
  /** The PR's head branch (older Hosts don't send it). */
  head_ref?: string | null
  /** One simple review status for the row chip (older Hosts don't send it). */
  review_state?: MyPrReviewStatus
  /** Other people's changes-requested reviews that have a text. */
  change_requests?: MyPrActivity[]
  /** The devdy project tracking the repo. */
  project_id?: string | null
  /** The most relevant linked session (desktop only). */
  session?: MyPrSession | null
}

export type MyPrReviewStatus = 'waiting' | 'changes_requested' | 'commented' | 'approved'

/** A session linked to a PR. */
export interface MyPrSession {
  run_id: string
  project_id: string
  /** Effective status when the list was read (live wins over the DB). */
  status: string
  source: 'created' | 'branch' | 'manual'
  title: string | null
  at: string
}

export interface CachedMyPrs {
  items: MyPrItem[]
  errors: { account_label: string; message: string }[]
  fetched_at: string
}

export type CiTone = 'ok' | 'failed' | 'running'

/** CI as the row shows it; null when the PR has no checks. */
export function ciTone(state: string | null): CiTone | null {
  if (state === 'SUCCESS') return 'ok'
  if (state === 'FAILURE' || state === 'ERROR') return 'failed'
  if (state === 'PENDING' || state === 'EXPECTED') return 'running'
  return null
}

// --- PR Inbox tabs --------------------------------------------------------------
// Four peer tabs by what comes next: PRs others asked the user to review, then
// the user's own PRs split by the backend's group — to fix (with drafts), waiting
// for others, ready to merge.

export type PrInboxTab = 'review' | 'fix' | 'wait' | 'ready'
export type MyPrTab = Exclude<PrInboxTab, 'review'>
export const PR_INBOX_TABS: readonly PrInboxTab[] = ['review', 'fix', 'wait', 'ready']
export const MY_PR_TABS: readonly MyPrTab[] = ['fix', 'wait', 'ready']

/** The tab a PR of the user's lists under. */
export function myPrTabOf(item: Pick<MyPrItem, 'group'>): MyPrTab {
  if (item.group === 'ready') return 'ready'
  if (item.group === 'waiting') return 'wait'
  return 'fix'
}

/** The search matches the title, repo, number or a reviewer. */
export function matchesMyPrQuery(item: MyPrItem, query: string): boolean {
  const q = query.trim().toLowerCase()
  return !q || [item.title, `${item.owner}/${item.repo}#${item.number}`, `${item.repo} #${item.number}`, ...item.reviewers.map(r => r.login)]
    .some(s => s.toLowerCase().includes(q))
}

/** A tab's PRs (hidden drafts left out) matching the search, drafts last. */
export function myPrsInTab(
  items: readonly MyPrItem[],
  tab: MyPrTab,
  opts: { query?: string; showDrafts?: boolean } = {},
): MyPrItem[] {
  const shown = items.filter(i =>
    myPrTabOf(i) === tab
    && ((opts.showDrafts ?? true) || i.group !== 'draft')
    && matchesMyPrQuery(i, opts.query ?? ''),
  )
  return [...shown.filter(i => i.group !== 'draft'), ...shown.filter(i => i.group === 'draft')]
}

/** PRs per tab, as the tab bar counts them (hidden drafts left out). */
export function myPrTabCounts(items: readonly MyPrItem[], showDrafts: boolean): Record<MyPrTab, number> {
  const out: Record<MyPrTab, number> = { fix: 0, wait: 0, ready: 0 }
  for (const i of items) if (showDrafts || i.group !== 'draft') out[myPrTabOf(i)] += 1
  return out
}

/** PRs with a new response per tab (the dot on each tab). */
export function myPrTabNews(items: readonly MyPrItem[], seen: MyPrsSeen, showDrafts: boolean): Record<MyPrTab, number> {
  const out: Record<MyPrTab, number> = { fix: 0, wait: 0, ready: 0 }
  for (const i of items) if ((showDrafts || i.group !== 'draft') && hasNewResponse(i, seen)) out[myPrTabOf(i)] += 1
  return out
}

// --- Grouping inside a My PRs tab ------------------------------------------------

export type MyPrGroupBy = 'project' | 'repo' | 'account' | 'none'
export const MY_PR_GROUP_BYS: readonly MyPrGroupBy[] = ['project', 'repo', 'account', 'none']

export function sanitizeMyPrGroupBy(raw: unknown): MyPrGroupBy {
  return (MY_PR_GROUP_BYS as readonly unknown[]).includes(raw) ? raw as MyPrGroupBy : 'project'
}

/** One collapsible group of a My PRs tab. `all` is the one headerless group of
 * `none`; `unmapped` holds the PRs of repos no devdy project tracks. */
export interface MyPrSection {
  key: string
  kind: 'normal' | 'unmapped' | 'all'
  label: string
  items: MyPrItem[]
}

/** `items` (in the order given) grouped by `groupBy`: the biggest groups first,
 * then by name; "not in devdy" last. */
export function groupMyPrSections(items: readonly MyPrItem[], groupBy: MyPrGroupBy): MyPrSection[] {
  if (groupBy === 'none') return items.length ? [{ key: 'all', kind: 'all', label: '', items: [...items] }] : []
  const byKey = new Map<string, MyPrSection>()
  for (const i of items) {
    let key: string
    let label: string
    let kind: MyPrSection['kind'] = 'normal'
    if (groupBy === 'project') {
      if (i.project_name) {
        key = `project:${i.project_id ?? i.project_name}`
        label = i.project_name
      } else {
        key = 'unmapped'
        label = ''
        kind = 'unmapped'
      }
    } else if (groupBy === 'repo') {
      label = `${i.owner}/${i.repo}`
      key = `repo:${label.toLowerCase()}`
    } else {
      label = i.account_label
      key = `account:${i.account_id ?? i.account_label}`
    }
    const section = byKey.get(key)
    if (section) section.items.push(i)
    else byKey.set(key, { key, kind, label, items: [i] })
  }
  return [...byKey.values()].sort((a, b) =>
    Number(a.kind === 'unmapped') - Number(b.kind === 'unmapped')
    || b.items.length - a.items.length
    || a.label.localeCompare(b.label))
}

/** The "to fix" group header's summary: new responses and failed CI. */
export function myPrSectionSummary(items: readonly MyPrItem[], seen: MyPrsSeen): { newCount: number; ciFailed: number } {
  return {
    newCount: items.filter(i => hasNewResponse(i, seen)).length,
    ciFailed: items.filter(i => ciTone(i.ci_state) === 'failed').length,
  }
}

/** What this device has seen: `since` is when it started tracking (older
 * responses are not "new"), `keys` the latest seen response per PR. */
export interface MyPrsSeen {
  since: string
  keys: Record<string, string>
}

export function emptySeen(now: string): MyPrsSeen {
  return { since: now, keys: {} }
}

/** Validate what was read back from storage. */
export function sanitizeSeen(raw: unknown, now: string): MyPrsSeen {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return emptySeen(now)
  const r = raw as Record<string, unknown>
  if (typeof r.since !== 'string' || Number.isNaN(Date.parse(r.since))) return emptySeen(now)
  const keys: Record<string, string> = {}
  if (r.keys && typeof r.keys === 'object' && !Array.isArray(r.keys)) {
    for (const [k, v] of Object.entries(r.keys)) {
      if (typeof v === 'string' && !Number.isNaN(Date.parse(v))) keys[k] = v
    }
  }
  return { since: r.since, keys }
}

/** Someone responded since the user last opened this PR's details. */
export function hasNewResponse(item: MyPrItem, seen: MyPrsSeen): boolean {
  if (!item.last_activity) return false
  return Date.parse(item.last_activity.at) > Date.parse(seen.keys[item.key] ?? seen.since)
}

function latest(a: string | undefined, b: string): string {
  return a !== undefined && Date.parse(a) >= Date.parse(b) ? a : b
}

/** Both windows' view of what was seen: the earliest start, the latest mark per PR. */
export function mergeSeen(a: MyPrsSeen, b: MyPrsSeen): MyPrsSeen {
  const keys = { ...a.keys }
  for (const [k, at] of Object.entries(b.keys)) keys[k] = latest(keys[k], at)
  return { since: Date.parse(a.since) <= Date.parse(b.since) ? a.since : b.since, keys }
}

/** `item` marked as seen; keys of PRs missing from `items` are dropped (leave
 * `items` out when the list may be incomplete). */
export function markSeen(seen: MyPrsSeen, item: MyPrItem, items?: readonly MyPrItem[]): MyPrsSeen {
  const open = items && new Set(items.map(i => i.key))
  const keys = Object.fromEntries(Object.entries(seen.keys).filter(([k]) => !open || open.has(k)))
  if (item.last_activity) keys[item.key] = latest(keys[item.key], item.last_activity.at)
  return { since: seen.since, keys }
}

/** The seen state in `localStorage`, shared by every window of this device.
 * `storage` is a getter because reading `localStorage` itself can throw. */
export function seenStorage(key: string, storage: () => Pick<Storage, 'getItem' | 'setItem'>) {
  function read(): unknown {
    try {
      return JSON.parse(storage().getItem(key) ?? 'null')
    } catch {
      return null
    }
  }
  function save(seen: MyPrsSeen): MyPrsSeen {
    try {
      storage().setItem(key, JSON.stringify(seen))
    } catch {
      /* storage unavailable: the in-memory state still works */
    }
    return seen
  }
  return {
    /** Saved right away: `since` must survive a restart before anything is opened. */
    load: (now: string): MyPrsSeen => save(sanitizeSeen(read(), now)),
    /** Apply `change` on top of what another window may have saved meanwhile. */
    update: (current: MyPrsSeen, change: (seen: MyPrsSeen) => MyPrsSeen): MyPrsSeen =>
      save(change(mergeSeen(current, sanitizeSeen(read(), current.since)))),
  }
}

/** Reviewers shown as avatars, and how many stay behind "+N". */
export function splitReviewers(reviewers: readonly MyPrReviewer[], max: number): { shown: MyPrReviewer[]; more: number } {
  return { shown: reviewers.slice(0, max), more: Math.max(0, reviewers.length - max) }
}

/** List key: a team and a user, or two entries of one login, must not collide. */
export function reviewerKey(r: MyPrReviewer, index: number): string {
  return `${r.kind}:${r.login}:${index}`
}

/** Drafts that match the search but are not shown because drafts are hidden. */
export function hiddenDraftCount(items: readonly MyPrItem[], query: string, showDrafts: boolean): number {
  if (showDrafts) return 0
  return items.filter(i => i.group === 'draft' && matchesMyPrQuery(i, query)).length
}

/** What the tab's body shows. A known list always wins over an error (that is
 * a banner above it), and "no PRs" is only claimed when nothing failed. */
export function myPrsBody(s: {
  itemCount: number
  /** The first load finished, whatever its outcome. */
  loaded: boolean
  loading: boolean
  failed: boolean
}): 'list' | 'loading' | 'error' | 'empty' {
  if (s.itemCount > 0) return 'list'
  if (!s.loaded || s.loading) return 'loading'
  return s.failed ? 'error' : 'empty'
}

/** Where a clicked notification leads in the PR Inbox window. Mirrors the Rust
 * payload of `take_pr_inbox_target` / `pr-inbox-focus`. */
export interface PrInboxTarget {
  tab: 'asked' | 'mine'
  key: string | null
}

/** The next step to a notification's PR: keep waiting for the first load and
 * for the view to be on screen (a hidden one cannot scroll), tell the user it is
 * gone, or open it on its tab (showing drafts for it when they are hidden). */
export function planMyPrFocus(
  key: string,
  s: { items: readonly MyPrItem[]; loaded: boolean; onScreen: boolean; showDrafts: boolean },
): { step: 'wait' } | { step: 'missing' } | { step: 'open'; tab: MyPrTab; revealDrafts: boolean } {
  if (!s.loaded || !s.onScreen) return { step: 'wait' }
  const item = s.items.find(i => i.key === key)
  if (!item) return { step: 'missing' }
  return { step: 'open', tab: myPrTabOf(item), revealDrafts: item.group === 'draft' && !s.showDrafts }
}
