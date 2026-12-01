/**
 * Order for "Sort by activity" in the tab strip's right-click menu: project
 * tabs waiting on a permission first, then ones with a run streaming, then
 * everything else. Stable — tabs of the same rank keep their relative order.
 */
export interface TabActivity {
  running: boolean
  pending: number
}

export function activityRank(a: TabActivity | null | undefined): number {
  if (!a) return 2
  if (a.pending > 0) return 0
  if (a.running) return 1
  return 2
}

/** The items reordered by activity rank (stable); a new array. */
export function sortByActivity<T>(items: readonly T[], activity: (item: T) => TabActivity | null | undefined): T[] {
  return items
    .map((item, i) => ({ item, i, rank: activityRank(activity(item)) }))
    .sort((a, b) => a.rank - b.rank || a.i - b.i)
    .map((x) => x.item)
}
