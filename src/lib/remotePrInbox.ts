// Pure logic behind the Remote Controller's PR tab (the desktop PR Inbox on a
// phone): which review state a PR is in, which filter it sits under, which
// action its AI button offers, and the search / bot / project filter. Tauri- and i18n-free so node:test can run it.

/** The fields of a PR these helpers read (a subset of the wire `PrInboxInfo`). */
export interface PrLike {
  key: string
  owner: string
  repo: string
  number: number
  title: string
  author_login: string
  author_is_bot: boolean
  labels: string[]
  updated_at: string
  draft?: boolean
  mapped: boolean
  project_id: string | null
  existing_run_id: string | null
  existing_run_status: string | null
  updated_since_review: boolean
}

/** A run as the phone's run list knows it (live status). */
export interface RunStatusLike {
  id: string
  status: string
  /** Running by the Host's run registry (an older Host omits it). */
  live?: boolean
}

/** The PR's review run as far as the phone knows it (null: no review run). */
export interface ReviewRun {
  status: string | null
  live?: boolean
}

/** Where a PR's review stands (desktop `reviewStatusOf`). */
export type PrReviewState = 'unmapped' | 'not_reviewed' | 'running' | 'reviewed' | 'updated'

/** The tab's filter (mockup P20): to review (never reviewed, new commits since,
 * or a repo Devdy does not know yet), being reviewed, reviewed. */
export type PrFilterTab = 'need' | 'running' | 'reviewed'
export const PR_FILTERS: readonly PrFilterTab[] = ['need', 'running', 'reviewed']

/** What the PR's AI button does (the only way into a session from the row). */
export type PrAction = 'review' | 'starting' | 'view' | 'review_again' | 'none'

/**
 * The review run's status: the live run list wins (it follows every turn),
 * the inbox's snapshot is the fallback for a run the list does not hold.
 */
export function reviewRun(pr: PrLike, runs: readonly RunStatusLike[]): ReviewRun | null {
  if (!pr.existing_run_id) return null
  const listed = runs.find((r) => r.id === pr.existing_run_id)
  return listed ? { status: listed.status, live: listed.live } : { status: pr.existing_run_status }
}

/** Being reviewed now — the phone's run rule (`isRunning` in remoteDashboard):
 * the Host's `live` when it says, else `running` alone. A `fetched` run (the
 * PR was fetched for review but the session never started) is not. */
export function isReviewActive(run: ReviewRun | null): boolean {
  if (!run) return false
  return typeof run.live === 'boolean' ? run.live : run.status === 'running'
}

export function prReviewState(pr: PrLike, run: ReviewRun | null): PrReviewState {
  if (!pr.mapped) return 'unmapped'
  if (!pr.existing_run_id) return 'not_reviewed'
  if (isReviewActive(run)) return 'running'
  // Fetched for review, never started: nothing was reviewed yet.
  if (run?.status === 'fetched') return 'not_reviewed'
  return pr.updated_since_review ? 'updated' : 'reviewed'
}

/**
 * The AI button: AI review on a PR with no session, Review again once new
 * commits landed, otherwise open the session (running or done); none for a
 * repo Devdy does not know. `busy` = a start / re-review this phone sent is
 * in flight. `hasRun`: a review session exists already (fetched but never
 * started) — open it, where the composer starts it, rather than create another.
 */
export function prAction(state: PrReviewState, busy: boolean, hasRun = false): PrAction {
  if (busy) return 'starting'
  switch (state) {
    case 'unmapped':
      return 'none'
    case 'not_reviewed':
      return hasRun ? 'view' : 'review'
    case 'updated':
      return 'review_again'
    case 'running':
    case 'reviewed':
      return 'view'
  }
}

/** Which filter a review state sits under. */
export function prFilterOf(state: PrReviewState): PrFilterTab {
  if (state === 'running') return 'running'
  if (state === 'reviewed') return 'reviewed'
  return 'need'
}

/** How many PRs each filter holds. */
export function prCounts(states: readonly PrReviewState[]): Record<PrFilterTab, number> {
  const out: Record<PrFilterTab, number> = { need: 0, running: 0, reviewed: 0 }
  for (const s of states) out[prFilterOf(s)]++
  return out
}

/** The row's one-line note, most telling first (null = nothing to say). */
export type PrNote = 'unmapped' | 'updated' | 'running' | 'draft' | 'reviewed'

export function prNote(pr: PrLike, state: PrReviewState): PrNote | null {
  if (state === 'unmapped' || state === 'updated' || state === 'running') return state
  if (pr.draft) return 'draft'
  return state === 'reviewed' ? 'reviewed' : null
}

export interface PrFilter {
  query: string
  hideBots: boolean
  /** null = every project (unmapped PRs included). */
  projectId: string | null
}

/** Whether `pr` matches the search: number, repo, title, author or a label. */
export function matchesPrQuery(pr: PrLike, query: string): boolean {
  const q = query.trim().toLowerCase().replace(/^#/, '')
  if (!q) return true
  const hay = [
    String(pr.number),
    `${pr.owner}/${pr.repo}`,
    `${pr.repo}#${pr.number}`,
    pr.title,
    pr.author_login,
    ...pr.labels,
  ]
    .join('\n')
    .toLowerCase()
  return q.split(/\s+/).every((word) => hay.includes(word))
}

/**
 * The PRs to show, newest activity first. A project scope keeps that
 * project's PRs only (an unmapped PR belongs to none).
 */
export function filterPrs<T extends PrLike>(items: readonly T[], filter: PrFilter): T[] {
  return items
    .filter((pr) => !(filter.hideBots && pr.author_is_bot))
    .filter((pr) => filter.projectId === null || pr.project_id === filter.projectId)
    .filter((pr) => matchesPrQuery(pr, filter.query))
    .sort((a, b) => Date.parse(b.updated_at || '0') - Date.parse(a.updated_at || '0') || a.key.localeCompare(b.key))
}

/** How many bot PRs the bot switch hides from `items`. */
export function botCount(items: readonly PrLike[]): number {
  return items.filter((pr) => pr.author_is_bot).length
}
