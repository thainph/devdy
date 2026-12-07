// What a session changed, rebuilt from its own tool calls — the Remote Control
// "Changed files" sheet. Engine-agnostic like `toolFiles.ts`: Claude's
// Edit / MultiEdit / Write, Codex `fileChange` (`changes[]`) and `apply_patch`
// text all land as per-file before/after parts with +/− counts. Nothing here
// touches the disk: it is what the stream says, not `git diff`.

import { changedFiles, codexEditParts, toolFileTarget, unifiedHunks, writeActionOf, type ChangedFile, type DiffPart } from './toolFiles.ts'
import { diffStats } from './diff.ts'
import { matchProjectFile } from './fileLinks.ts'

export interface SessionChange extends ChangedFile {
  added: number
  removed: number
  /** Every edit to the file, oldest first. */
  parts: DiffPart[]
}

interface ToolEntryLike {
  kind: string
  name?: string
  input?: unknown
  result?: { is_error: boolean }
}

const str = (v: unknown): string => (typeof v === 'string' ? v : '')
const obj = (v: unknown): Record<string, unknown> => (v && typeof v === 'object' ? (v as Record<string, unknown>) : {})

// `*** Add File: x` / `*** Update File: x` / `*** Delete File: x` headers.
const PATCH_HEADER_RE = /^\*\*\* (Add|Update|Delete) File: (.+)$/

/** Codex `apply_patch` text → one part per hunk, tagged with its file. */
export function patchParts(patch: string): DiffPart[] {
  const out: DiffPart[] = []
  let cur: { op: string; path: string; lines: string[] } | null = null
  const flush = () => {
    if (!cur) return
    if (cur.op === 'Add') {
      const after = cur.lines.map((l) => (l.startsWith('+') ? l.slice(1) : l)).join('\n')
      if (after) out.push({ before: '', after, path: cur.path })
    } else if (cur.op === 'Update') {
      for (const p of unifiedHunks(cur.lines.join('\n'))) out.push({ ...p, path: cur.path })
    }
    cur = null
  }
  for (const line of patch.split('\n')) {
    const m = line.match(PATCH_HEADER_RE)
    if (m) {
      flush()
      cur = { op: m[1], path: m[2].trim(), lines: [] }
      continue
    }
    if (line.startsWith('*** ')) {
      // `*** End Patch`, `*** Move to:`, `*** End of File`: envelope, not content.
      if (/^\*\*\* End Patch/.test(line)) flush()
      continue
    }
    cur?.lines.push(line)
  }
  flush()
  return out
}

/** The before/after parts one write tool call carries. A part without `path`
 * belongs to the call's single target. */
export function toolEditParts(name: string, input: unknown): DiffPart[] {
  const o = obj(input)
  const n = (name || '').toLowerCase()
  if (o.changes) return codexEditParts(o)
  for (const k of ['input', 'patch']) {
    if (/^\*\*\* (?:Add|Update|Delete) File: /m.test(str(o[k]))) return patchParts(str(o[k]))
  }
  if (n === 'multiedit' && Array.isArray(o.edits)) {
    return o.edits.map(obj).map((e) => ({ before: str(e.old_string), after: str(e.new_string) })).filter((d) => d.before || d.after)
  }
  if (n === 'write') {
    const after = str(o.content)
    return after ? [{ before: '', after }] : []
  }
  if (n.includes('edit')) {
    const before = str(o.old_string)
    const after = str(o.new_string)
    return before || after ? [{ before, after }] : []
  }
  return []
}

interface CountedPart {
  /** The file it belongs to (a Codex part's own path, else the call's target). */
  file: string
  part: DiffPart
  added: number
  removed: number
}

// One write call's parts with their +/− counts, per input object (a tool's
// input is never mutated, and its result replaces the entry, not the input):
// the line diffs run once per edit rather than on every call over the session.
const partsCache = new WeakMap<object, CountedPart[]>()
function countedParts(name: string, input: unknown): CountedPart[] {
  const cached = input && typeof input === 'object' ? partsCache.get(input) : undefined
  if (cached) return cached
  const primary = toolFileTarget(input)
  const out = toolEditParts(name, input).map((part) => ({
    file: part.path ?? primary ?? '',
    part: { before: part.before, after: part.after },
    ...diffStats(part.before, part.after),
  }))
  if (input && typeof input === 'object') partsCache.set(input, out)
  return out
}

/** Every file the session wrote, with its edits and +/− totals. */
export function sessionChanges(entries: readonly ToolEntryLike[]): SessionChange[] {
  const files = changedFiles(entries)
  const byPath = new Map<string, SessionChange>(files.map((f) => [f.path, { ...f, added: 0, removed: 0, parts: [] }]))
  for (const e of entries) {
    if (e.kind !== 'tool' || !writeActionOf(e.name ?? '') || e.result?.is_error) continue
    for (const c of countedParts(e.name ?? '', e.input)) {
      const file = byPath.get(c.file)
      if (!file) continue
      file.parts.push(c.part)
      file.added += c.added
      file.removed += c.removed
    }
  }
  return [...byPath.values()]
}

/** Sum of a change list's +/− for the session chip. */
export function changeTotals(changes: readonly SessionChange[]): { added: number; removed: number } {
  return changes.reduce((t, c) => ({ added: t.added + c.added, removed: t.removed + c.removed }), { added: 0, removed: 0 })
}

/** Split a `path:42` / `path:42-50` / `path#L42` reference into path + line. */
export function splitLineRef(raw: string): { path: string; line: number | null } {
  const m = raw.match(/^(.+?)(?::(\d+)(?:[-:]\d+)?|#L(\d+)(?:-L?\d+)?)$/)
  if (!m) return { path: raw, line: null }
  return { path: m[1], line: parseInt(m[2] ?? m[3], 10) }
}

/**
 * A StreamLog `fileMatcher` over the Host's project file list that keeps a
 * `:line` suffix (`src/a.ts:42` → `src/a.ts:42`), so a tap can jump there.
 * The open handler splits it back with {@link splitLineRef}.
 */
export function lineAwareMatcher(files: readonly string[]): (raw: string) => string | null {
  const set = new Set(files)
  return (raw) => {
    const token = raw.trim()
    const direct = matchProjectFile(token, set)
    if (direct) return direct
    const { path, line } = splitLineRef(token.replace(/[)\].,;'"`]+$/, ''))
    if (line == null) return null
    const hit = matchProjectFile(path, set)
    return hit ? `${hit}:${line}` : null
  }
}

export function isMarkdownPath(path: string): boolean {
  return /\.(md|markdown|mdx)$/i.test(path)
}
