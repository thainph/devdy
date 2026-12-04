// The Remote Control web RunPane's composer and prompt logic: the `/` and `@`
// palettes, the mentions a turn carries, and how a PermissionPrompt answer
// becomes the wire decision. Pure (no Vue / DOM) so node:test runs it:
// src/lib/__tests__/runComposer.test.mjs.

/** Rows a palette shows at most. */
export const PALETTE_LIMIT = 50

/** The `/command` being typed (the whole input is `/<word>`), or null. */
export function slashQuery(text: string): string | null {
  const m = /^\/([a-zA-Z0-9_-]*)$/.exec(text)
  return m ? m[1] : null
}

/** Slash command names starting with `query` (case-insensitive). */
export function slashMatches(names: readonly string[], query: string, limit = PALETTE_LIMIT): string[] {
  const q = query.toLowerCase()
  return names.filter((n) => n.toLowerCase().startsWith(q)).slice(0, limit)
}

/** The `@mention` under the caret: where its `@` is and what follows it, or
 * null (no `@` in the current word, or one glued to a previous word). */
export function mentionAt(text: string, caret: number): { start: number; query: string } | null {
  let i = caret - 1
  while (i >= 0) {
    const ch = text[i]
    if (ch === '@') break
    if (ch === ' ' || ch === '\n' || ch === '\t') return null
    i--
  }
  if (i < 0) return null
  const prev = i > 0 ? text[i - 1] : ''
  if (prev && !/\s/.test(prev)) return null
  return { start: i, query: text.slice(i + 1, caret) }
}

/**
 * How well `path` matches `q` (lower-case); -1 = no match. Exact basename >
 * basename prefix > basename substring > path substring > fuzzy subsequence —
 * so the file being typed surfaces ahead of paths that merely contain it.
 */
export function mentionScore(path: string, q: string): number {
  const lp = path.toLowerCase()
  const slash = lp.lastIndexOf('/')
  const base = slash >= 0 ? lp.slice(slash + 1) : lp
  if (base === q) return 1000
  if (base.startsWith(q)) return 900 - base.length
  const bi = base.indexOf(q)
  if (bi >= 0) return 700 - bi - base.length * 0.01
  const pi = lp.indexOf(q)
  if (pi >= 0) return 500 - pi - lp.length * 0.01
  let qi = 0
  for (let i = 0; i < lp.length && qi < q.length; i++) {
    if (lp[i] === q[qi]) qi++
  }
  if (qi === q.length) return 200 - lp.length * 0.01
  return -1
}

/** The project files the `@` palette lists for `query`, best first. */
export function mentionMatches(files: readonly string[], query: string, limit = PALETTE_LIMIT): string[] {
  const q = query.toLowerCase()
  if (!q) return files.slice(0, limit)
  const scored: { p: string; s: number }[] = []
  for (const p of files) {
    const s = mentionScore(p, q)
    if (s >= 0) scored.push({ p, s })
  }
  scored.sort((a, b) => b.s - a.s)
  return scored.slice(0, limit).map((x) => x.p)
}

/** Replace the `@query` at `start…caret` with `` `path` `` (and a space). */
export function insertMention(text: string, start: number, caret: number, path: string): { text: string; caret: number } {
  const before = text.slice(0, start)
  const insert = `\`${path}\` `
  return { text: before + insert + text.slice(caret), caret: before.length + insert.length }
}

/** The project files a turn mentions (backticked paths that exist), in order. */
export function turnMentions(text: string, files: readonly string[]): string[] {
  const known = new Set(files)
  const out: string[] = []
  const re = /`([^`]+)`/g
  let m: RegExpExecArray | null
  while ((m = re.exec(text))) {
    const p = m[1].trim().replace(/\/$/, '')
    if (known.has(p) && !out.includes(p)) out.push(p)
  }
  return out
}

/** A PermissionPrompt answer as the Remote Control wire decision. */
export function wireDecision(
  decision: 'allow' | 'deny',
  remember: boolean,
): 'allow_once' | 'allow_always' | 'deny_once' | 'deny_always' {
  if (decision === 'allow') return remember ? 'allow_always' : 'allow_once'
  return remember ? 'deny_always' : 'deny_once'
}

/** Tools an Always never applies to (the Host refuses it): a bare MCP prompt
 * (the server/tool unnamed), a plan review, a question. */
const NEVER_REMEMBERED: readonly string[] = ['MCP', 'ExitPlanMode', 'AskUserQuestion']

/** "Always" may be offered for a prompt: the Host accepts remembered answers
 * (feature `remember`), it is not a broker prompt (gh / ssh / aws …) and its
 * tool is one an Always applies to. */
export function webAllowAlways(req: { once_only?: boolean; tool_name?: string }, hostRemembers: boolean): boolean {
  return hostRemembers && !req.once_only && !NEVER_REMEMBERED.includes(req.tool_name ?? '')
}

/** Image types a turn can carry: the engines take these as image blocks, and
 * the Host refuses anything else. */
export const SENDABLE_IMAGE_TYPES: readonly string[] = ['image/png', 'image/jpeg', 'image/gif', 'image/webp']

/** Whether a picked / pasted / dropped file of type `mime` can go with a turn. */
export function isSendableImage(mime: string): boolean {
  return SENDABLE_IMAGE_TYPES.includes(mime.toLowerCase())
}

/** Biggest image a turn may carry (the phone composer's limit). */
export const MAX_ATTACHMENT_BYTES = 10 * 1024 * 1024
/** Biggest non-image file uploaded to the Host first (`MAX_UPLOAD_BYTES` in
 * src-tauri/src/remote/uploads.rs: what fits one sealed WebSocket message). */
export const MAX_UPLOAD_BYTES = 8 * 1024 * 1024

/** The largest size a file of type `mime` may have: images go with the turn,
 * other files are uploaded to the Host first. */
export function attachmentLimit(mime: string): number {
  return isSendableImage(mime) ? MAX_ATTACHMENT_BYTES : MAX_UPLOAD_BYTES
}

/** One account of the quota context, as {@link runOverBudget} reads it. */
export interface BudgetAccount {
  key: string
  engine: 'claude' | 'codex'
  active: boolean
  tone: string
}

/**
 * Whether the account the next turn runs on is over its plan limit — the web
 * counterpart of the desktop's `get_run_budget` preflight, read from the quota
 * the Host already pushed. Codex is the `codex` account; Claude is the picked
 * managed account (`claudeAccountId`), else the one the Host marks in use,
 * else the first (the default). No numbers: not over.
 */
export function runOverBudget(
  accounts: readonly BudgetAccount[],
  engine: string,
  claudeAccountId: string,
): boolean {
  if (engine === 'codex') return accounts.find((a) => a.engine === 'codex')?.tone === 'over'
  const claude = accounts.filter((a) => a.engine === 'claude')
  const acct =
    (claudeAccountId && claude.find((a) => a.key === `claude:${claudeAccountId}`)) ||
    claude.find((a) => a.active) ||
    claude[0]
  return acct?.tone === 'over'
}

/**
 * The prompt with attached files appended as backticked absolute paths, under
 * `label` — the desktop's `composePrompt` (the agent Reads them).
 */
export function composeFilePrompt(text: string, paths: readonly string[], label: string): string {
  if (!paths.length) return text
  const list = paths.map((p) => `- \`${p}\``).join('\n')
  const block = `${label}\n${list}`
  return text ? `${text}\n\n${block}` : block
}
