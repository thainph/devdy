/** Find a contiguous group of missing visible pages without reading prefetch pages. */
export function missingPageRange(
  first: number,
  last: number,
  hasPage: (page: number) => boolean,
  maxPages = 8,
): { start: number; count: number } | null {
  let start = first
  while (start <= last && hasPage(start)) start++
  if (start > last) return null
  let end = start + 1
  while (end <= last && end - start < maxPages && !hasPage(end)) end++
  return { start, count: end - start }
}
