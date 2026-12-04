// Shared grouping API for GitHub Mentions (desktop GithubMentionsView + web MentionsPane).
// Pure: no Vue, no Tauri, no store imports — node:test can run it.
export {
  groupMentions,
  splitByCategory,
  MENTION_CATEGORIES,
  MENTION_REASONS,
  categoryOf,
  checkStatusOf,
  checkGoal,
  isStale,
  mentionedAt,
  type MentionGroup,
  type MentionGroupBy,
  type MentionCategory,
  type MentionCheckStatus,
  type MentionItem,
} from './githubMentions.ts'
