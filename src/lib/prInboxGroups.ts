// Shared grouping API for the PR Inbox (desktop PrInboxView + web PrInboxPane).
// Pure: no Vue, no Tauri, no store imports — node:test can run it.
export {
  groupPrInbox,
  isGroupCollapsedByDefault,
  PR_GROUP_BY_OPTIONS,
  UNMAPPED_GROUP_KEY,
  BOTS_GROUP_KEY,
  ALL_GROUP_KEY,
  type PrGroup,
  type PrGroupBy,
  type PrGroupKind,
  type GroupedPrInbox,
} from './prInboxGrouping.ts'
