// "My PRs" in the Remote Control web client: what the list shows for a given
// store state. Pure, shared by the phone and the desktop layout.

import { ciTone, type MyPrItem } from './myPrs.ts'

export interface MyPrsListState {
  items: readonly unknown[] | null
  refreshing: boolean
  failed_accounts: readonly string[]
  /** The Host's last fetch failed (code). */
  fetchError: string | null
  /** The request itself was refused or never sent. */
  loadFailed: boolean
}

export type MyPrsPhase = 'loading' | 'failed' | 'empty' | 'list'

/** A failure only takes the whole screen while there is nothing to show, and
 * "no PRs" is only claimed when nothing failed. A Host that has not fetched yet
 * answers with an empty list, which is loading. */
export function myPrsPhase(s: MyPrsListState): MyPrsPhase {
  if (s.items?.length) return 'list'
  if (s.loadFailed) return 'failed'
  if (s.items === null || s.refreshing) return 'loading'
  return s.fetchError || s.failed_accounts.length ? 'failed' : 'empty'
}

/** "Changes requested" is the only reason the PR needs the user: the row says
 * so in words, as threads, conflicts and CI already have theirs. */
export function onlyChangesRequested(pr: MyPrItem): boolean {
  return pr.reviewers.some((r) => !r.is_bot && r.state === 'changes_requested')
    && pr.unresolved_count === 0 && !pr.conflict && ciTone(pr.ci_state) !== 'failed'
}
