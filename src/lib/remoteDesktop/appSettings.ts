// The web Settings page's bookkeeping for the desktop settings it edits over
// Remote Control (C/desktop/sources/appSettings.ts). Pure logic only — no Vue
// imports — so it is unit-tested directly (src/lib/__tests__/remoteAppSettings.test.mjs).

/** The keys of `next` whose value differs from `prev` (what to write back). */
export function changedSettings(prev: Record<string, string>, next: Record<string, string>): Record<string, string> {
  const out: Record<string, string> = {}
  for (const [k, v] of Object.entries(next)) if (String(v) !== String(prev[k] ?? '')) out[k] = String(v)
  return out
}

/** One prompt row as the editor holds it. */
export interface PromptRow {
  id: string
  title: string
  body: string
}

/**
 * What saving an edited row means: nothing while it is blank (the desktop
 * drops blank rows too), an add the first time it has content, else an
 * update when it differs from the Host's copy.
 */
export function promptWrite(
  row: PromptRow,
  saved: readonly PromptRow[],
): 'none' | 'add' | 'update' {
  if (!row.title.trim() && !row.body.trim()) return 'none'
  const onHost = saved.find((p) => p.id === row.id)
  if (!onHost) return 'add'
  return onHost.title !== row.title.trim() || onHost.body !== row.body ? 'update' : 'none'
}

/**
 * The editor's rows once the Host's library arrives: the Host's order and
 * text, plus rows still being written here (blank new rows, or an edit not
 * sent yet — `dirty`) kept where they were.
 */
export function mergePromptRows(
  local: readonly PromptRow[],
  saved: readonly PromptRow[],
  dirty: ReadonlySet<string>,
): PromptRow[] {
  const savedIds = new Set(saved.map((p) => p.id))
  const out: PromptRow[] = saved.map((p) => (dirty.has(p.id) ? (local.find((l) => l.id === p.id) ?? { ...p }) : { ...p }))
  for (const l of local) if (!savedIds.has(l.id) && (dirty.has(l.id) || (!l.title.trim() && !l.body.trim()))) out.push(l)
  return out
}
