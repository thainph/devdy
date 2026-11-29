// Shell-command history of one session, for the Bash commands side panel.
//
// Built from the session's tool entries: every `Bash` call (Codex
// `commandExecution` items arrive already rewritten to `Bash` by its sidecar)
// becomes one row; Claude's `BashOutput` polls of a background command are
// folded into the command they read. Not realtime — a command shows as running
// until its tool_result lands. Pure, so it is testable with `node --test`.
import type { StreamEntry } from './streamEvents'

/**
 * success / failed — the result arrived (failed = `is_error`);
 * running    — no result yet while the session is live;
 * background — started with `run_in_background` and not seen finishing;
 * interrupted — no result and the session is no longer running.
 */
export type BashStatus = 'success' | 'failed' | 'running' | 'background' | 'interrupted'

export interface BashCommand {
  /** The tool_use id — also the chat anchor of the step (`data-tool-id`). */
  id: string
  command: string
  description: string
  background: boolean
  /** The tool_result text, plus any `BashOutput` reads of a background run. */
  output: string
  status: BashStatus
  truncated: boolean
  resultIds: string[]
  /** Structured exit code when available, otherwise parsed from output. */
  exitCode: number | null
  startedAt: number | null
  endedAt: number | null
  durationMs: number | null
}

type ToolEntry = Extract<StreamEntry, { kind: 'tool' }>

function obj(v: unknown): Record<string, unknown> {
  return v && typeof v === 'object' ? (v as Record<string, unknown>) : {}
}
function str(v: unknown): string {
  return typeof v === 'string' ? v : ''
}

/** `N` from a Claude error result that starts with `Exit code N`. */
export function parseExitCode(content: string): number | null {
  const m = /^\s*Exit code (-?\d+)/.exec(content)
  return m ? Number(m[1]) : null
}

// Claude's reply when a command is sent to the background: names the shell id
// later `BashOutput` calls read from.
const BG_ID_RE = /running in background with ID:\s*([\w-]+)/i

// `BashOutput` replies are tag-wrapped: <status>…</status> <exit_code>…</exit_code>
// <stdout>…</stdout> <stderr>…</stderr>.
function tag(text: string, name: string): string | null {
  const m = new RegExp(`<${name}>([\\s\\S]*?)</${name}>`).exec(text)
  return m ? m[1] : null
}

/** The readable part of a `BashOutput` reply: its stdout / stderr, else the raw text. */
export function bashOutputText(text: string): string {
  const out = tag(text, 'stdout')
  const err = tag(text, 'stderr')
  if (out === null && err === null) return text
  return [out, err].filter((s): s is string => !!s && !!s.trim()).map((s) => s.replace(/^\n+|\n+$/g, '')).join('\n')
}

function appendOutput(base: string, more: string): string {
  if (!more) return base
  return base ? `${base}\n${more}` : more
}

/**
 * Every shell command of `entries`, oldest first. `live`: the session is still
 * running — a command without a result is then `running`, otherwise
 * `interrupted`.
 */
export function bashHistory(entries: readonly StreamEntry[], opts: { live?: boolean } = {}): BashCommand[] {
  const live = opts.live ?? false
  const out: BashCommand[] = []
  const byShellId = new Map<string, BashCommand>()
  for (const e of entries) {
    if (e.kind !== 'tool') continue
    const tool = e as ToolEntry
    if (tool.name === 'Bash') {
      const input = obj(tool.input)
      const background = input.run_in_background === true
      const result = tool.result
      const content = result?.content ?? ''
      const failed = !!result?.is_error
      const startedAt = tool.ts ?? null
      let status: BashStatus
      if (result) status = failed ? 'failed' : background ? (live ? 'background' : 'interrupted') : 'success'
      else status = live ? 'running' : 'interrupted'
      const endedAt = result && !background ? (tool.resultTs ?? null) : null
      const cmd: BashCommand = {
        id: tool.id,
        command: str(input.command),
        description: str(input.description),
        background,
        output: content,
        status,
        truncated: !!result?.truncated,
        resultIds: result ? [tool.id] : [],
        exitCode: result?.exit_code ?? (failed ? parseExitCode(content) : result && !background ? 0 : null),
        startedAt,
        endedAt,
        durationMs: startedAt !== null && endedAt !== null ? Math.max(0, endedAt - startedAt) : null,
      }
      out.push(cmd)
      const shellId = background ? BG_ID_RE.exec(content)?.[1] : undefined
      if (shellId) byShellId.set(shellId, cmd)
    } else if (tool.name === 'BashOutput') {
      const input = obj(tool.input)
      const target = byShellId.get(str(input.bash_id) || str(input.shell_id))
      if (!target || !tool.result) continue
      target.resultIds.push(tool.id)
      target.truncated ||= !!tool.result.truncated
      const text = tool.result.content
      target.output = appendOutput(target.output, bashOutputText(text))
      // A poll that saw the command end settles it.
      const state = tag(text, 'status')?.trim()
      if (state && state !== 'running') {
        const code = tag(text, 'exit_code')
        target.exitCode = code !== null && code.trim() !== '' ? Number(code.trim()) : target.exitCode
        target.status = state === 'completed' && (target.exitCode ?? 0) === 0 ? 'success' : 'failed'
        target.endedAt = tool.resultTs ?? tool.ts ?? null
        target.durationMs =
          target.startedAt !== null && target.endedAt !== null ? Math.max(0, target.endedAt - target.startedAt) : null
      }
    }
  }
  return out
}

export interface BashFilter {
  query: string
  onlyFailed: boolean
  hideBackground: boolean
}

/** Case-insensitive match on the command, its description or its output. */
export function bashMatches(cmd: BashCommand, query: string): boolean {
  const q = query.trim().toLowerCase()
  if (!q) return true
  return (
    cmd.command.toLowerCase().includes(q) ||
    cmd.description.toLowerCase().includes(q) ||
    cmd.output.toLowerCase().includes(q)
  )
}

export function filterBashCommands(cmds: readonly BashCommand[], f: BashFilter): BashCommand[] {
  return cmds.filter(
    (c) => (!f.onlyFailed || c.status === 'failed') && (!f.hideBackground || !c.background) && bashMatches(c, f.query),
  )
}

/** `text` cut into plain and matching runs, for highlighting `query` without v-html. */
export function highlightSegments(text: string, query: string): { text: string; match: boolean }[] {
  const q = query.trim().toLowerCase()
  if (!q || !text) return text ? [{ text, match: false }] : []
  const lower = text.toLowerCase()
  const parts: { text: string; match: boolean }[] = []
  let from = 0
  for (let i = lower.indexOf(q); i >= 0; i = lower.indexOf(q, i + q.length)) {
    if (i > from) parts.push({ text: text.slice(from, i), match: false })
    parts.push({ text: text.slice(i, i + q.length), match: true })
    from = i + q.length
  }
  if (from < text.length) parts.push({ text: text.slice(from), match: false })
  return parts
}

export interface BashSummary {
  count: number
  failed: number
  /** Sum of the known durations. */
  totalMs: number
}

export function bashSummary(cmds: readonly BashCommand[]): BashSummary {
  let failed = 0
  let totalMs = 0
  for (const c of cmds) {
    if (c.status === 'failed') failed++
    if (c.durationMs !== null) totalMs += c.durationMs
  }
  return { count: cmds.length, failed, totalMs }
}

/**
 * The first and last `keep` characters of a long output, for an inline view
 * (a live run's output is uncapped and a build log can run to megabytes).
 * `omitted` is how many characters were left out of the middle.
 */
export function capOutput(text: string, keep = 16 * 1024): { head: string; tail: string; omitted: number } {
  if (text.length <= keep * 2) return { head: text, tail: '', omitted: 0 }
  return { head: text.slice(0, keep), tail: text.slice(text.length - keep), omitted: text.length - keep * 2 }
}
