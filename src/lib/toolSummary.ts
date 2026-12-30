// Folding a finished run of tool steps into one summary line ("Read 2 files,
// ran 1 command"), which expands back to the rows (StreamLog).
//
// A "step run" is a maximal stretch of consecutive tool / thinking entries; it
// is finished once a chat entry (text, result, user…) follows it. Folding is
// deliberately conservative: only a run with at least two tool calls, all of
// them answered without error, none opened by the reader, folds.
//
// Tests: src/lib/__tests__/toolSummary.test.mjs
import { toolFileTargets } from './toolFiles.ts'

export type ToolCategory = 'read' | 'search' | 'edit' | 'run' | 'web' | 'agent' | 'mcp' | 'todo' | 'other'

export function toolCategory(name: string): ToolCategory {
  const n = (name || '').toLowerCase()
  if (n === 'mcp' || n.startsWith('mcp__')) return 'mcp'
  if (n === 'read' || n === 'notebookread') return 'read'
  if (n === 'grep' || n === 'glob' || n === 'ls' || n === 'toolsearch') return 'search'
  if (n === 'edit' || n === 'multiedit' || n === 'write' || n === 'notebookedit') return 'edit'
  if (n === 'bash' || n === 'bashoutput' || n === 'killshell' || n === 'killbash') return 'run'
  if (n === 'webfetch' || n === 'websearch') return 'web'
  if (n === 'task' || n === 'agent') return 'agent'
  if (n === 'todowrite') return 'todo'
  return 'other'
}

/** The fields of a stream entry this module reads. */
export interface StepEntry {
  kind: string
  name?: string
  input?: unknown
  result?: { is_error: boolean } | null
}

export function isStep(e: StepEntry): boolean {
  return e.kind === 'tool' || e.kind === 'thinking'
}

/**
 * The step run that ends right before index `end` (exclusive), as
 * `[start, end)`, or null when `list[end - 1]` isn't a step.
 */
export function stepRunBefore(list: readonly StepEntry[], end: number): { start: number; end: number } | null {
  let start = end
  while (start > 0 && isStep(list[start - 1])) start--
  return start < end ? { start, end } : null
}

/**
 * The step run containing index `i`, extended both ways, or null when
 * `list[i]` isn't a step.
 */
export function stepRunAround(list: readonly StepEntry[], i: number): { start: number; end: number } | null {
  if (!list[i] || !isStep(list[i])) return null
  let start = i
  while (start > 0 && isStep(list[start - 1])) start--
  let end = i + 1
  while (end < list.length && isStep(list[end])) end++
  return { start, end }
}

/**
 * Whether the run `[start, end)` folds: it is followed by a chat entry, has at
 * least two tool calls that the summary names (todo updates don't count — the
 * summary leaves them out, so it would be empty), each call answered and none
 * failed, and none `opened` (the reader expanded it, or it starts open like a
 * plan).
 */
export function isFoldableRun(
  list: readonly StepEntry[],
  start: number,
  end: number,
  opened: (e: StepEntry) => boolean,
): boolean {
  if (end >= list.length) return false
  let tools = 0
  for (let i = start; i < end; i++) {
    const e = list[i]
    if (e.kind !== 'tool') continue
    if (!e.result || e.result.is_error || opened(e)) return false
    if (toolCategory(e.name ?? '') !== 'todo') tools++
  }
  return tools >= 2
}

export interface SummaryPart {
  category: ToolCategory
  count: number
}

/**
 * The summary of a run's tool calls, one part per category in order of first
 * appearance. Reads and edits count distinct files (a file read twice is one
 * file); everything else counts calls. Todo updates are left out: they are
 * bookkeeping, not work.
 */
export function summarizeTools(list: readonly StepEntry[]): SummaryPart[] {
  const order: ToolCategory[] = []
  const calls = new Map<ToolCategory, number>()
  const files = new Map<ToolCategory, Set<string>>()
  for (const e of list) {
    if (e.kind !== 'tool') continue
    const cat = toolCategory(e.name ?? '')
    if (cat === 'todo') continue
    if (!calls.has(cat)) order.push(cat)
    calls.set(cat, (calls.get(cat) ?? 0) + 1)
    if (cat === 'read' || cat === 'edit') {
      const set = files.get(cat) ?? new Set<string>()
      const targets = toolFileTargets(e.input)
      // No path known: count the call as its own file.
      if (targets.length) for (const p of targets) set.add(p)
      else set.add(`\u0000${set.size}`)
      files.set(cat, set)
    }
  }
  return order.map((category) => ({
    category,
    count: files.get(category)?.size ?? calls.get(category) ?? 0,
  }))
}

/**
 * Join translated parts into one line, first letter capitalised:
 * `wrap` places the list in its sentence (e.g. Vietnamese "Đã {list}").
 */
export function joinSummary(parts: readonly string[], separator: string, wrap: (list: string) => string): string {
  const s = wrap(parts.join(separator))
  return s ? s.charAt(0).toLocaleUpperCase() + s.slice(1) : s
}
