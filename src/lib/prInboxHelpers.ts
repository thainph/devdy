// Pure view helpers shared by the desktop PR inbox (views/PrInboxView.vue) and
// the Remote Control desktop pane (controller/desktop/views/PrInboxPane.vue).
// Same rules as its siblings prInboxFilters.ts / prInboxGrouping.ts: no Vue, no
// Tauri (the controller bundle guard rejects it), i18n only through the `t`
// handed in. Run: node --test src/lib/__tests__/prInboxHelpers.test.mjs
import type { PrInboxItem } from '@/stores/prInbox'
import type { TodoPrefill } from './focus.ts'
import type { PrFilterOption, PrFilterOptions, PrFilters } from './prInboxFilters.ts'
import { UNMAPPED_PROJECT_VALUE } from './prInboxFilters.ts'
import type { PrGroup } from './prInboxGrouping.ts'
import { isGroupCollapsedByDefault } from './prInboxGrouping.ts'

type Translate = (key: string, params?: Record<string, unknown>) => string
type PrFilterDimension = keyof PrFilters

/** i18n key of each filter dimension's title (the filter summary line). */
export const FILTER_TITLE_KEYS: Record<PrFilterDimension, string> = {
  projects: 'prInbox.filters.project',
  authors: 'prInbox.filters.author',
  accounts: 'prInbox.filters.account',
  statuses: 'prInbox.filters.status',
}

/** Display label of a filter option: statuses and "Not in devdy" are translated. */
export function filterOptionLabel(dimension: PrFilterDimension, o: PrFilterOption, t: Translate): string {
  if (dimension === 'statuses') return t(`prInbox.status.${o.value}`)
  if (dimension === 'projects' && o.value === UNMAPPED_PROJECT_VALUE) return t('prInbox.notInDevdyGroup')
  return o.label
}

export interface PrFilterChip {
  key: string
  dimension: PrFilterDimension
  value: string
  title: string
  label: string
}

/** Every filter value that currently applies (the summary line under the header). */
export function activeFilterChips(active: PrFilters, options: PrFilterOptions, t: Translate): PrFilterChip[] {
  return (Object.keys(FILTER_TITLE_KEYS) as PrFilterDimension[]).flatMap(dimension =>
    (active[dimension] as string[]).map(value => {
      const option = options[dimension].find(o => o.value === value)
      return {
        key: `${dimension}:${value}`,
        dimension,
        value,
        title: t(FILTER_TITLE_KEYS[dimension]),
        label: option ? filterOptionLabel(dimension, option, t) : value,
      }
    }),
  )
}

/** Whether a group is collapsed: the saved choice, else the group's default. */
export function isPrGroupCollapsed(collapsed: Record<string, boolean>, group: PrGroup): boolean {
  return collapsed[group.key] ?? isGroupCollapsedByDefault(group)
}

/** Header label of a group; the special kinds are translated. */
export function prGroupLabel(group: PrGroup, t: Translate): string {
  if (group.kind === 'unmapped') return t('prInbox.notInDevdyGroup')
  if (group.kind === 'bots') return t('prInbox.botsGroup')
  return group.label || t('prInbox.unknownGroup')
}

/**
 * The rows the keyboard walks, keyed per group (one PR can sit in two groups);
 * collapsed groups are skipped.
 */
export function visiblePrRows(
  groups: PrGroup[],
  isCollapsed: (group: PrGroup) => boolean,
  rowKey: (group: PrGroup, item: PrInboxItem) => string,
): Map<string, PrInboxItem> {
  const rows = new Map<string, PrInboxItem>()
  for (const group of groups) {
    if (group.kind !== 'all' && isCollapsed(group)) continue
    for (const item of group.items) rows.set(rowKey(group, item), item)
  }
  return rows
}

/** "+ Todo" from the card menu (Focus §3.1), prefilled from the PR. */
export function prTodoPrefill(item: PrInboxItem, t: Translate): TodoPrefill {
  return {
    text: t('focus.capture.reviewPr', { title: item.title, number: item.number }),
    projectId: item.project_id,
    sourceUrl: item.html_url,
  }
}
