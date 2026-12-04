/**
 * InboxSource adapters for the Remote Control desktop layout.
 * Maps wire types (PrInboxInfo, MentionInfo) → desktop-compatible types
 * (PrInboxItem, MentionItem), so the shared presentational components
 * (PrInboxCard, MentionCard) work in both desktop and web panes.
 */
import type { PrInboxItem, PrInboxReviewerAccount, PrRequestedReviewer } from '@/stores/prInbox'
import type { MentionItem } from '@/lib/githubMentions'
import type { PrInboxInfo, MentionInfo } from '../../protocol'
import type { PrStore } from '../../prStore'
import type { MentionsStore } from '../../mentionsStore'
import { computed } from 'vue'

/** Map a wire PrInboxInfo to a desktop PrInboxItem (best-effort on missing fields). */
export function wirePrToItem(pr: PrInboxInfo): PrInboxItem {
  const reviewerAccounts: PrInboxReviewerAccount[] = (pr.reviewer_accounts ?? []).map((a: { account_id: string; account_label: string }) => ({
    account_id: a.account_id,
    account_label: a.account_label,
  }))
  if (reviewerAccounts.length === 0 && pr.account_label) {
    reviewerAccounts.push({ account_id: '', account_label: pr.account_label })
  }
  const requestedReviewers: PrRequestedReviewer[] = (pr.requested_reviewers ?? []).map((r: { login_or_slug: string; kind: 'user' | 'team'; avatar_url: string | null }) => ({
    login_or_slug: r.login_or_slug,
    kind: r.kind === 'team' ? 'team' as const : 'user' as const,
    avatar_url: r.avatar_url ?? null,
  }))
  return {
    account_id: reviewerAccounts[0]?.account_id ?? '',
    account_label: pr.account_label,
    owner: pr.owner,
    repo: pr.repo,
    number: pr.number,
    title: pr.title,
    html_url: pr.html_url,
    author_login: pr.author_login,
    author_avatar_url: pr.author_avatar_url ?? null,
    author_is_bot: pr.author_is_bot,
    draft: pr.draft,
    labels: pr.labels,
    updated_at: pr.updated_at,
    mapped: pr.mapped,
    project_id: pr.project_id ?? null,
    repo_id: null,
    project_name: pr.project_name ?? null,
    existing_run_id: pr.existing_run_id ?? null,
    existing_run_status: pr.existing_run_status ?? null,
    reviewer_accounts: reviewerAccounts,
    requested_reviewers: requestedReviewers,
    updated_since_review: pr.updated_since_review,
    review_decision: pr.review_decision ?? null,
    ci_state: pr.ci_state ?? null,
    additions: pr.additions ?? null,
    deletions: pr.deletions ?? null,
    reviewed_elsewhere_by: pr.reviewed_elsewhere_by ?? null,
    reviewers_known: !!(pr.requested_reviewers),
  }
}

/** Map a wire MentionInfo to a desktop MentionItem (best-effort on missing fields). */
export function wireMentionToItem(m: MentionInfo): MentionItem {
  const keyParts = m.key.split(':')
  const accountId = keyParts[0] ?? ''
  const threadId = keyParts.slice(1).join(':') || m.key
  return {
    key: m.key,
    thread_id: threadId,
    account_id: accountId,
    account_label: m.account_label,
    account_login: m.account_login,
    reason: (m.reason ?? 'mention') as 'mention' | 'team_mention' | 'comment' | 'author',
    unread: m.unread ?? false,
    kind: m.kind as 'PullRequest' | 'Issue' | 'Discussion',
    owner: m.owner,
    repo: m.repo,
    number: m.number ?? null,
    title: m.title,
    html_url: m.html_url,
    updated_at: m.updated_at,
    trigger: (m.author_login || m.snippet)
      ? {
          id: 0,
          author_login: m.author_login ?? '',
          author_avatar_url: '',
          body: m.snippet ?? '',
          html_url: m.html_url,
          created_at: m.updated_at,
          review_comment: false,
          path: null,
        }
      : null,
    newer_comments: m.newer_comments ?? 0,
    answered: m.answered,
    answered_at: null,
    project_id: m.project_id ?? null,
    repo_id: null,
    project_name: m.project_name ?? null,
    existing_run_id: m.existing_run_id ?? null,
    existing_run_status: m.existing_run_status ?? null,
    state: m.state,
    reacted: false,
    user_is_author: false,
    audience: 1,
    cc: false,
    later: [],
    checked_at: m.updated_at,
    category: m.category,
    category_source: m.category_source ?? 'auto',
    category_reason: m.category_reason ?? null,
    summary: m.summary ?? null,
    triage_pending: m.triage_pending ?? false,
  }
}

/** InboxSource for the web PR Inbox pane. */
export function createPrInboxSource(prStore: PrStore) {
  return {
    items: computed(() =>
      prStore.state.items ? prStore.state.items.map(wirePrToItem) : null
    ),
    refresh() { prStore.refresh() },
    loading: computed(() => prStore.state.refreshing),
    error: computed(() => prStore.state.fetchError),
    failedAccounts: computed(() => prStore.state.failedAccounts),
    review(key: string) { return prStore.review(key) },
    reviewAgain(key: string) { return prStore.reviewAgain(key) },
    busyKeys: computed(() => prStore.state.busy),
  }
}

export type PrInboxWebSource = ReturnType<typeof createPrInboxSource>

/** InboxSource for the web Mentions pane. */
export function createMentionsSource(mentionsStore: MentionsStore) {
  return {
    items: computed(() =>
      mentionsStore.state.items ? mentionsStore.state.items.map(wireMentionToItem) : null
    ),
    refresh() { mentionsStore.refresh() },
    loading: computed(() => mentionsStore.state.refreshing),
    error: computed(() => mentionsStore.state.fetchError),
    failedAccounts: computed(() => mentionsStore.state.failedAccounts),
    checkStart(key: string) { return mentionsStore.checkStart(key) },
    dismiss(key: string) { mentionsStore.dismiss(key) },
    busyKeys: computed(() => mentionsStore.state.busy),
  }
}

export type MentionsWebSource = ReturnType<typeof createMentionsSource>
