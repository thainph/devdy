// "My PRs" rows tied to their linked session: the review chip and the one
// action button. Pure — free of Vue and
// Tauri, unit-tested in __tests__/myPrSessions.test.mjs.

import type { MyPrItem, MyPrReviewStatus } from './myPrs.ts'

/** The row's one action button:
 * - `fix`  — feedback to address and no session running on it: resume the
 *            linked session with it (or start a new one);
 * - `run`  — the linked session is running: open it;
 * - `view` — a linked session, nothing to do: open it;
 * - `none` — no session: start a new one on the PR. */
export type MyPrAction = 'fix' | 'run' | 'view' | 'none'

/** The item's review status; derived from its reviewers for a Host that
 * doesn't send it. */
export function reviewStatusOf(item: MyPrItem): MyPrReviewStatus {
  if (item.review_state) return item.review_state
  const people = item.reviewers.filter(r => !r.is_bot)
  if (item.review_decision === 'CHANGES_REQUESTED' || people.some(r => r.state === 'changes_requested')) {
    return 'changes_requested'
  }
  if (item.review_decision === 'APPROVED' || people.some(r => r.state === 'approved' || r.state === 'approved_stale')) {
    return 'approved'
  }
  if (item.unresolved_count > 0 || item.last_activity || people.some(r => r.state === 'commented')) return 'commented'
  return 'waiting'
}

/** Review feedback the author still has to address. */
export function needsFix(item: MyPrItem): boolean {
  return reviewStatusOf(item) === 'changes_requested' || item.unresolved_count > 0
}

export function isSessionRunning(status: string | null | undefined): boolean {
  return status === 'running'
}

/** The action button for a row. `sessionStatus`: the linked session's
 * effective status (live wins over the list's snapshot), null without one. */
export function myPrAction(item: MyPrItem, sessionStatus: string | null): MyPrAction {
  const linked = !!item.session
  if (linked && isSessionRunning(sessionStatus)) return 'run'
  if (needsFix(item)) return 'fix'
  return linked ? 'view' : 'none'
}

/** Chip classes per review status (same palette as the PR Inbox chips). */
export const REVIEW_STATUS_CHIP: Record<MyPrReviewStatus, string> = {
  waiting: 'bg-muted text-muted-foreground',
  changes_requested: 'bg-destructive/10 text-destructive',
  commented: 'bg-info/10 text-info',
  approved: 'bg-success/10 text-success',
}

/** Reviewers whose avatars the row shows: people who answered first, then
 * those asked; bots only when `showBots`. */
export function rowReviewers(item: MyPrItem, showBots: boolean, max = 3) {
  const people = item.reviewers.filter(r => showBots || !r.is_bot)
  return { shown: people.slice(0, max), more: Math.max(0, people.length - max) }
}
