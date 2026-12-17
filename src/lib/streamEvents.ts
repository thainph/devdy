import { estimateCost } from './pricing'
import { carriesOver, parseModelUsage, turnTotals, type ModelUsageMap } from './modelUsage'

/** A pasted/attached image carried on a user message. `data` is raw base64. */
export interface ImageAttachment {
  media_type: string
  data: string
}

/**
 * A piece of editor context the IDE integration auto-injects into a user turn
 * (e.g. the file currently open, or the user's selection). It arrives wrapped in
 * an `<ide_*>` tag inside the user message text — not something the user typed —
 * so we lift it out into its own compact entry instead of rendering raw XML.
 */
export interface IdeContextItem {
  kind: 'opened' | 'selection' | 'other'
  /** Absolute file path the context refers to, when present. */
  path?: string
  /** Extra detail, e.g. a line range for a selection. */
  detail?: string
}

// Matches a complete `<ide_xxx>…</ide_xxx>` block (the IDE integration's
// context wrapper). Used to lift these out of the visible user text.
const IDE_TAG_RE = /<(ide_[a-z_]+)>([\s\S]*?)<\/\1>/g

function interpretIdeTag(tag: string, inner: string): IdeContextItem {
  const body = inner.trim()
  if (tag === 'ide_opened_file') {
    const m = body.match(/opened the file (.+?) in the IDE/i)
    return { kind: 'opened', path: m?.[1]?.trim() }
  }
  if (tag === 'ide_selection') {
    const range = body.match(/lines?\s+(\d+)\s+to\s+(\d+)\s+from\s+(.+?)\s*[:.]/i)
    if (range) return { kind: 'selection', path: range[3].trim(), detail: `L${range[1]}–${range[2]}` }
    const from = body.match(/from\s+(.+?)\s*[:.]/i)
    return { kind: 'selection', path: from?.[1]?.trim() }
  }
  return { kind: 'other', detail: body.slice(0, 80) }
}

/** Split IDE context tags out of a user message: returns the lifted items plus
 * the remaining text the user actually typed. */
export function parseIdeContext(text: string): { items: IdeContextItem[]; rest: string } {
  if (!text.includes('<ide_')) return { items: [], rest: text }
  const items: IdeContextItem[] = []
  const rest = text
    .replace(IDE_TAG_RE, (_m, tag: string, inner: string) => {
      items.push(interpretIdeTag(tag, inner))
      return ''
    })
    .trim()
  return { items, rest }
}

/**
 * Push a user turn, lifting any IDE context tags out of the raw `<ide_*>` XML
 * so it never shows up verbatim. The editor sends opened-file/selection context
 * as its own synthetic user message right before the one the user types, so we
 * also absorb a standalone `ide-context` entry sitting immediately before this
 * turn — the chip then rides inside the user bubble for a seamless look. A
 * truly orphan context (no typed message follows) stays as its own entry.
 */
function finalizeUserEntry(
  state: Pick<StreamState, 'entries'>,
  text: string,
  images?: ImageAttachment[],
  ts?: number,
): void {
  const { items, rest } = parseIdeContext(text)
  const merged = [...items]
  // Pull in any immediately-preceding standalone IDE context (chronological
  // order preserved: earlier synthetic context first, then this turn's own).
  while (state.entries.length) {
    const last = state.entries[state.entries.length - 1]
    if (last.kind !== 'ide-context') break
    merged.unshift(...last.items)
    state.entries.pop()
  }
  if (rest || images?.length) {
    state.entries.push({
      kind: 'user',
      text: rest,
      ...(images?.length ? { images } : {}),
      ...(merged.length ? { ideContext: merged } : {}),
      ...(ts !== undefined ? { ts } : {}),
    })
  } else if (merged.length) {
    state.entries.push({ kind: 'ide-context', items: merged })
  }
}

const CMD_NAME_RE = /<command-name>([\s\S]*?)<\/command-name>/
const CMD_ARGS_RE = /<command-args>([\s\S]*?)<\/command-args>/
const CMD_MSG_RE = /<command-message>([\s\S]*?)<\/command-message>/
const CMD_STDOUT_RE = /<local-command-stdout>([\s\S]*?)<\/local-command-stdout>/
const CMD_CAVEAT_RE = /<local-command-caveat>[\s\S]*?<\/local-command-caveat>/

/**
 * Local slash commands (`/compact`, `/login`, …) arrive as synthetic user
 * messages wrapped in `<command-*>` / `<local-command-stdout>` tags rather than
 * anything the user typed — preceded by a standalone `<local-command-caveat>`
 * preamble meant only for the model. Detect those, lift the structured bits
 * out, drop the caveat, and return whatever real text is left over (`null` when
 * the message had none of these tags; `''` when it was pure boilerplate). The
 * invocation and its stdout come as two adjacent messages, so a stdout-only
 * message is folded back into the preceding `command` entry.
 */
function handleCommandMessage(state: Pick<StreamState, 'entries'>, text: string): string | null {
  if (
    !text.includes('<command-name>') &&
    !text.includes('<local-command-stdout>') &&
    !text.includes('<local-command-caveat>')
  ) {
    return null
  }
  const name = CMD_NAME_RE.exec(text)?.[1]?.trim()
  const args = CMD_ARGS_RE.exec(text)?.[1]?.trim()
  const stdout = CMD_STDOUT_RE.exec(text)?.[1]?.trim()
  if (name) {
    state.entries.push({ kind: 'command', name, ...(args ? { args } : {}), ...(stdout ? { stdout } : {}) })
  } else if (stdout) {
    const lastIdx = state.entries.length - 1
    const last = state.entries[lastIdx]
    // Replace, never mutate: live entries are shallow-reactive (see liveRuns).
    if (last && last.kind === 'command' && !last.stdout) state.entries[lastIdx] = { ...last, stdout }
    else state.entries.push({ kind: 'command', name: '', stdout })
  }
  return text
    .replace(CMD_CAVEAT_RE, '')
    .replace(CMD_NAME_RE, '')
    .replace(CMD_MSG_RE, '')
    .replace(CMD_ARGS_RE, '')
    .replace(CMD_STDOUT_RE, '')
    .trim()
}

const SKILL_BODY_RE = /^Base directory for this skill:\s*(\S+)/
const SESSION_NUDGE_PREFIX = '[session] '

const TASK_OPEN_RE = /^<task-notification>\s*<task-id>/
const TASK_CLOSE = '</task-notification>'

/**
 * Is this the CLI's "background task finished" wake-up? Its `origin` says so;
 * run logs mirrored before that field was kept only have the text. A missing
 * closing tag is accepted (the turn navigator's records are cut to a length),
 * text after it is not: that is a user quoting a notification.
 */
function isTaskNotification(e: Record<string, unknown>, text: string): boolean {
  const kind = (e.origin as Record<string, unknown> | null | undefined)?.kind
  if (typeof kind === 'string') return kind === 'task-notification'
  return TASK_OPEN_RE.test(text) && (text.endsWith(TASK_CLOSE) || !text.includes(TASK_CLOSE))
}

/** A task notification as a marker: its summary, then whatever the task reported. */
function taskEntry(text: string): Extract<StreamEntry, { kind: 'injected' }> {
  const tag = (name: string) => new RegExp(`<${name}>([\\s\\S]*?)</${name}>`).exec(text)?.[1]?.trim()
  const summary = tag('summary')
  const file = tag('output-file')
  const body = [summary, tag('event'), tag('result'), file && `\`${file}\``].filter(Boolean).join('\n\n')
  return { kind: 'injected', source: 'task', ...(summary ? { label: summary } : {}), text: body || text }
}

/**
 * Classify a `type: 'user'` message that the harness injected rather than the
 * user typing it: a loaded skill body (`isSynthetic` on the live stream,
 * `isMeta` in transcripts), the conductor's worker-finished nudge, a background
 * task's notification, or any other meta message. Returns null for a real user turn. Command wrappers are left to
 * `handleCommandMessage`, which already renders them as slim markers.
 */
function classifyInjected(
  e: Record<string, unknown>,
  text: string,
): Extract<StreamEntry, { kind: 'injected' }> | null {
  if (text.startsWith(SESSION_NUDGE_PREFIX)) {
    return { kind: 'injected', source: 'session', text: text.slice(SESSION_NUDGE_PREFIX.length).trim() }
  }
  if (isTaskNotification(e, text)) return taskEntry(text)
  if (e.isSynthetic !== true && e.isMeta !== true) return null
  if (text.includes('<command-name>') || text.includes('<local-command-')) return null
  const skill = SKILL_BODY_RE.exec(text)
  if (skill) {
    const name = skill[1].replace(/\/+$/, '').split('/').pop() || skill[1]
    return { kind: 'injected', source: 'skill', label: name, text }
  }
  return { kind: 'injected', source: 'system', text }
}

export type StreamEntry =
  | {
      kind: 'system'
      model?: string
      tools?: string[]
      cwd?: string
      sessionId?: string
      slashCommands?: string[]
      /** `claude_code_version` — decides whether usage totals carry over resumes. */
      cliVersion?: string
    }
  /** `streaming`: still being assembled from partial deltas (live only).
   *  `ts` (on every chat kind): epoch ms the record was written — see `recordTs`. */
  | { kind: 'text'; text: string; streaming?: boolean; ts?: number }
  | { kind: 'thinking'; text: string; streaming?: boolean; ts?: number }
  | { kind: 'user'; text: string; images?: ImageAttachment[]; ideContext?: IdeContextItem[]; ts?: number }
  | { kind: 'ide-context'; items: IdeContextItem[] }
  | { kind: 'compact'; summary: string }
  | { kind: 'command'; name: string; args?: string; stdout?: string }
  /** Harness-injected user message (skill body, conductor nudge, task notification, meta) — collapsed by default. */
  | { kind: 'injected'; source: 'skill' | 'session' | 'task' | 'system'; label?: string; text: string }
  | {
      kind: 'tool'
      id: string
      name: string
      input: unknown
      displayName?: string
      serverDisplayName?: string
      result?: { content: string; is_error: boolean; exit_code?: number; truncated?: boolean }
      ts?: number
      /** When the tool_result arrived (same derivation as `ts`). */
      resultTs?: number
    }
  | {
      kind: 'result'
      text: string
      /** This turn's cost (for Claude: differenced from the SDK running totals). */
      cost_usd?: number
      cost_estimated?: boolean
      /** This turn's tokens, subagents included when `modelUsage` is present. */
      total_tokens?: number
      /** Raw SDK `modelUsage` running totals + the CLI that produced them. */
      model_usage?: ModelUsageMap
      cli_version?: string
      duration_ms?: number
      num_turns?: number
      is_error: boolean
      /** Model that answered the turn, when known. */
      model?: string
      /** When the turn finished. */
      ts?: number
    }
  | { kind: 'error'; text: string }
  /** `lines`: how many diagnostic lines were folded into `text` (see `pushLogLine`). */
  | { kind: 'log'; level: string; text: string; lines?: number }

/**
 * `entries` must only ever change by slot writes (`entries[i] = …`) and array
 * ops — never by mutating an entry object in place. The live store keeps them in
 * a shallow-reactive array, so an in-place field write would not re-render.
 */
export interface StreamState {
  entries: StreamEntry[]
  toolIndex: Map<string, number>
  /** Context-window occupancy after the last turn (parsed from a saved log). */
  contextTokens: number
  /** Model id seen on the latest `system.init` (for the context-window limit). */
  model: string | null
}

// ── Stable entry keys ────────────────────────────────────────────────────────
// StreamLog keys its v-for and per-entry UI state (expanded tool cards, copy
// flashes) by a stable id rather than the array index: loading older history
// prepends entries, which would shift every index — re-rendering the whole log
// and moving expand state onto the wrong entries. The id is assigned lazily the
// first time an entry is keyed and lives under a Symbol so it is invisible to
// JSON (the remote wire, saved state) and never shows up in field iteration,
// yet object spread — how an entry is replaced on a delta or a tool result —
// copies it to the replacement. Replacements built from scratch carry it over
// explicitly (`carryEntryKey`).
const ENTRY_KEY: unique symbol = Symbol('streamEntryKey')
type Keyed = { [ENTRY_KEY]?: number }
let nextEntryKey = 1

/**
 * Stable id for an entry, assigned on first use. Pass the RAW object (not a
 * reactive proxy): it is written during render and must not trigger effects.
 */
export function entryKey(entry: StreamEntry): number {
  const e = entry as StreamEntry & Keyed
  return e[ENTRY_KEY] ?? (e[ENTRY_KEY] = nextEntryKey++)
}

/** Give `to` (a freshly built replacement of `from`) the same stable id. */
function carryEntryKey(from: StreamEntry | undefined, to: StreamEntry): StreamEntry {
  const k = (from as (StreamEntry & Keyed) | undefined)?.[ENTRY_KEY]
  if (k !== undefined) (to as StreamEntry & Keyed)[ENTRY_KEY] = k
  return to
}

/** Most diagnostic lines folded into one `log` entry before a new one starts. */
export const LOG_FOLD_LINES = 50

/**
 * Append a diagnostic (`[log:*]`) line. Consecutive lines of one level fold into
 * the last entry (replaced, never mutated) rather than one entry each: a chatty
 * engine trace otherwise grows the transcript by thousands of entries, all of
 * them rendered. Nothing is dropped, and only the tail entry is ever replaced,
 * so tool indices stay valid.
 */
export function pushLogLine(entries: StreamEntry[], level: string, text: string): void {
  const i = entries.length - 1
  const last = entries[i]
  if (last?.kind === 'log' && last.level === level && (last.lines ?? 1) < LOG_FOLD_LINES) {
    entries[i] = { ...last, text: `${last.text}\n${text}`, lines: (last.lines ?? 1) + 1 }
    return
  }
  entries.push({ kind: 'log', level, text })
}

export function createStreamState(): StreamState {
  return { entries: [], toolIndex: new Map(), contextTokens: 0, model: null }
}

/** Placeholder shown for an image block inside a tool result (e.g. a Read of a
 *  PNG or a screenshot tool) instead of its base64 payload. A recognised block
 *  also names its media type: `[image image/png]`. */
const IMAGE_BLOCK_PLACEHOLDER = '[image]'

function isImageBlock(c: Record<string, unknown>): boolean {
  return c.type === 'image' || c.type === 'input_image' || c.type === 'image_url'
}

function blockText(content: unknown): string {
  if (typeof content === 'string') return content
  if (Array.isArray(content)) {
    return content
      .map((c) => {
        if (c && typeof c === 'object' && 'text' in c) return String((c as { text: unknown }).text ?? '')
        // Stringifying an image block dumps megabytes of base64 into the
        // transcript (and into a <pre> the browser must lay out) — say what it
        // was instead.
        if (c && typeof c === 'object' && isImageBlock(c as Record<string, unknown>)) {
          const img = parseImageBlock(c as Record<string, unknown>)
          return img ? `[image ${img.media_type}]` : IMAGE_BLOCK_PLACEHOLDER
        }
        return JSON.stringify(c)
      })
      .join('\n')
  }
  if (content == null) return ''
  return JSON.stringify(content)
}

/** Extract a base64 image from a Claude-shaped image block (as persisted in the
 * log) or a Codex-shaped `image_url` data URL. Returns null if unrecognized. */
function parseImageBlock(b: Record<string, unknown>): ImageAttachment | null {
  const source = b.source
  if (source && typeof source === 'object') {
    const s = source as Record<string, unknown>
    if (typeof s.data === 'string' && typeof s.media_type === 'string') {
      return { media_type: s.media_type, data: s.data }
    }
  }
  if (typeof b.image_url === 'string') {
    const m = /^data:([^;]+);base64,(.*)$/s.exec(b.image_url)
    if (m) return { media_type: m[1], data: m[2] }
  }
  return null
}

// ── Partial messages (`includePartialMessages`) ──────────────────────────────
// Live runs receive `stream_event`s wrapping the Anthropic streaming events.
// A text/thinking `content_block_start` opens a `streaming` entry, its deltas
// grow it, and the complete `assistant` message that follows replaces it in
// place (see `partialSlot`). Deltas are never persisted, so a saved log parses
// exactly as before. Only the main thread streams: subagent blocks interleave
// with it and keep arriving whole.

type PartialKind = 'text' | 'thinking'

function applyPartialEvent(entries: StreamEntry[], e: Record<string, unknown>, ts: number | undefined): void {
  if (e.parent_tool_use_id != null) return
  const ev = e.event as Record<string, unknown> | undefined
  if (!ev) return
  if (ev.type === 'content_block_start') {
    const cb = ev.content_block as Record<string, unknown> | undefined
    const stamp = ts !== undefined ? { ts } : {}
    if (cb?.type === 'text') entries.push({ kind: 'text', text: String(cb.text ?? ''), streaming: true, ...stamp })
    else if (cb?.type === 'thinking') entries.push({ kind: 'thinking', text: String(cb.thinking ?? ''), streaming: true, ...stamp })
    return
  }
  if (ev.type !== 'content_block_delta') return
  const d = ev.delta as Record<string, unknown> | undefined
  const [kind, chunk]: [PartialKind, unknown] | [null, null] =
    d?.type === 'text_delta' ? ['text', d.text]
      : d?.type === 'thinking_delta' ? ['thinking', d.thinking]
        : [null, null]
  if (!kind || typeof chunk !== 'string' || !chunk) return
  // Deltas belong to the block opened last. If there is none (the view
  // attached mid-block), drop them: the complete message still arrives.
  const open = streamingIndices(entries)
  const i = open[open.length - 1]
  const target = i === undefined ? undefined : entries[i]
  if (target?.kind !== kind) return
  // New object, not a mutation: StreamLog's v-memo keys on entry identity.
  entries[i] = { ...target, text: target.text + chunk }
}

/** How far back streaming entries are looked for: a turn's open blocks sit at
 *  the tail, give or take a few entries pushed meanwhile (a follow-up, logs). */
const PARTIAL_LOOKBACK = 50

/** Indices (ascending) of the entries still being streamed. */
function streamingIndices(entries: StreamEntry[]): number[] {
  const out: number[] = []
  for (let i = entries.length - 1; i >= Math.max(0, entries.length - PARTIAL_LOOKBACK); i--) {
    const en = entries[i]
    if ((en.kind === 'text' || en.kind === 'thinking') && en.streaming) out.unshift(i)
  }
  return out
}

/**
 * Index of the streaming entry a complete `kind` block should replace: the
 * earliest open one of that kind (a message's blocks stream in order, then
 * arrive whole in the same order). -1 when the block wasn't streamed.
 */
function partialSlot(entries: StreamEntry[], kind: PartialKind): number {
  return streamingIndices(entries).find(i => entries[i].kind === kind) ?? -1
}

/** Settle entries left open by a turn that ended without its complete block. */
export function settlePartials(entries: StreamEntry[]): void {
  for (const i of streamingIndices(entries)) {
    const en = entries[i] as { kind: PartialKind; text: string; ts?: number }
    entries[i] = carryEntryKey(entries[i], { kind: en.kind, text: en.text, ...(en.ts !== undefined ? { ts: en.ts } : {}) })
  }
}

/**
 * The model that answered a turn: the `result`'s own `model` (Codex), else the
 * latest `system.init`, else the costliest entry of Claude's `modelUsage`.
 */
function resultModel(e: Record<string, unknown>, entries: StreamEntry[]): string | undefined {
  if (typeof e.model === 'string' && e.model) return e.model
  for (let i = entries.length - 1; i >= 0; i--) {
    const x = entries[i]
    if (x.kind === 'system' && x.model) return x.model
  }
  const usage = parseModelUsage(e)
  if (!usage) return undefined
  return Object.entries(usage).sort((a, b) => b[1].cost - a[1].cost)[0]?.[0]
}

/**
 * Epoch ms of a stream-json record: its own `timestamp` (Claude's records and
 * the ones Devdy/Codex write carry one, e.g. `2026-11-29T12:33:01.704Z`), else
 * undefined.
 */
export function recordTs(evt: unknown): number | undefined {
  if (!evt || typeof evt !== 'object') return undefined
  const raw = (evt as Record<string, unknown>).timestamp
  if (typeof raw !== 'string' && typeof raw !== 'number') return undefined
  const ms = typeof raw === 'number' ? raw : Date.parse(raw)
  return Number.isFinite(ms) ? ms : undefined
}

/**
 * Fold one stream-json record into `state`. Entries it creates are stamped
 * with the record's `timestamp`, else `fallbackTs` — the live store passes the
 * receipt time; a saved log the last time seen (see `parseStreamLogWindow`).
 */
export function applyStreamEvent(
  state: Pick<StreamState, 'entries' | 'toolIndex'>,
  evt: unknown,
  fallbackTs?: number,
): void {
  if (!evt || typeof evt !== 'object') return
  const e = evt as Record<string, unknown>
  const type = e.type
  const ts = recordTs(e) ?? fallbackTs
  const stamp = ts !== undefined ? { ts } : {}

  if (type === 'system' && e.subtype === 'init') {
    state.entries.push({
      kind: 'system',
      model: typeof e.model === 'string' ? e.model : undefined,
      tools: Array.isArray(e.tools) ? (e.tools as string[]) : undefined,
      cwd: typeof e.cwd === 'string' ? e.cwd : undefined,
      sessionId: typeof e.session_id === 'string' ? e.session_id : undefined,
      slashCommands: Array.isArray(e.slash_commands) ? (e.slash_commands as unknown[]).map(String) : undefined,
      cliVersion: typeof e.claude_code_version === 'string' ? e.claude_code_version : undefined,
    })
    return
  }

  if (type === 'stream_event') {
    applyPartialEvent(state.entries, e, ts)
    return
  }

  if (type === 'assistant') {
    const message = e.message as Record<string, unknown> | undefined
    const content = (message?.content ?? []) as unknown[]
    const metaById = new Map<string, { displayName?: string; serverDisplayName?: string }>()
    const meta = e.tool_use_meta
    if (Array.isArray(meta)) {
      for (const raw of meta) {
        if (!raw || typeof raw !== 'object') continue
        const m = raw as Record<string, unknown>
        const id = typeof m.id === 'string' ? m.id : ''
        if (!id) continue
        metaById.set(id, {
          displayName: typeof m.display_name === 'string' ? m.display_name : undefined,
          serverDisplayName: typeof m.server_display_name === 'string' ? m.server_display_name : undefined,
        })
      }
    }
    const mainThread = e.parent_tool_use_id == null
    for (const block of content) {
      if (!block || typeof block !== 'object') continue
      const b = block as Record<string, unknown>
      if (b.type === 'text' || b.type === 'thinking') {
        const entry: StreamEntry = b.type === 'text'
          ? { kind: 'text', text: String(b.text ?? ''), ...stamp }
          : { kind: 'thinking', text: String(b.thinking ?? ''), ...stamp }
        // The complete block replaces the entry its deltas built, in place.
        const slot = mainThread ? partialSlot(state.entries, entry.kind) : -1
        if (slot >= 0) state.entries[slot] = carryEntryKey(state.entries[slot], entry)
        else state.entries.push(entry)
      } else if (b.type === 'tool_use') {
        const id = String(b.id ?? '')
        const idx = state.entries.length
        const toolMeta = metaById.get(id) ?? {}
        state.entries.push({
          kind: 'tool',
          id,
          name: String(b.name ?? 'tool'),
          input: b.input,
          ...(toolMeta.displayName ? { displayName: toolMeta.displayName } : {}),
          ...(toolMeta.serverDisplayName ? { serverDisplayName: toolMeta.serverDisplayName } : {}),
          ...stamp,
        })
        if (id) state.toolIndex.set(id, idx)
      }
    }
    return
  }

  if (type === 'user') {
    const message = e.message as Record<string, unknown> | undefined
    const rawContent = message?.content
    // Compaction summary — when context is compacted, Claude injects the
    // prior-conversation summary as a synthetic user message. Render it as a
    // divider, not a user bubble (it isn't something the user actually typed).
    if (isCompactSummaryEvent(e, rawContent)) {
      const summary = (typeof rawContent === 'string' ? rawContent : blockText(rawContent)).trim()
      if (summary) state.entries.push({ kind: 'compact', summary })
      return
    }
    // Plain-string content represents a user message we wrote via stdin
    // (the original prompt or a follow-up). Surface it as a 'user' entry.
    if (typeof rawContent === 'string') {
      const text = rawContent.trim()
      if (!text) return
      const injected = classifyInjected(e, text)
      if (injected) {
        state.entries.push(injected)
        return
      }
      const rest = handleCommandMessage(state, text)
      if (rest !== null) {
        if (rest) finalizeUserEntry(state, rest, undefined, ts)
        return
      }
      finalizeUserEntry(state, text, undefined, ts)
      return
    }
    const content = (rawContent ?? []) as unknown[]
    // A real user turn we sent may bundle text + image blocks; merge them into a
    // single 'user' bubble. tool_result blocks (the SDK's echo of tool outputs)
    // are folded back into their originating tool entry instead.
    let userText = ''
    const userImages: ImageAttachment[] = []
    for (const block of content) {
      if (!block || typeof block !== 'object') continue
      const b = block as Record<string, unknown>
      if (b.type === 'tool_result') {
        const useId = String(b.tool_use_id ?? '')
        const text = blockText(b.content)
        const isError = !!b.is_error
        const idx = state.toolIndex.get(useId)
        if (idx !== undefined) {
          const entry = state.entries[idx]
          // A new object, not a mutation: live entries are shallow-reactive (only
          // slot writes are tracked) and StreamLog's v-memo keys on identity.
          if (entry && entry.kind === 'tool') {
            state.entries[idx] = {
              ...entry,
              result: { content: text, is_error: isError, ...(typeof b.exit_code === 'number' ? { exit_code: b.exit_code } : {}), ...(b.truncated === true ? { truncated: true } : {}) },
              ...(ts !== undefined ? { resultTs: ts } : {}),
            }
          }
        }
      } else if (b.type === 'text') {
        const text = String(b.text ?? '').trim()
        if (text) userText = userText ? `${userText}\n${text}` : text
      } else if (b.type === 'image') {
        const img = parseImageBlock(b)
        if (img) userImages.push(img)
      }
    }
    if (userText) {
      const injected = classifyInjected(e, userText)
      if (injected) {
        state.entries.push(injected)
        return
      }
      const rest = handleCommandMessage(state, userText)
      if (rest !== null) userText = rest
    }
    if (userText || userImages.length) {
      finalizeUserEntry(state, userText, userImages, ts)
    }
    return
  }

  if (type === 'result') {
    // A turn cut short (interrupt, error) never sends the complete block: keep
    // what was streamed, but as a settled entry.
    settlePartials(state.entries)
    // Claude's SDK echoes the final assistant message in `result`, which we
    // already rendered as a `text` entry — drop it here so the "Completed"
    // summary doesn't duplicate that content. (Codex sends no result text.)
    const resultText = String(e.result ?? '')
    const lastText = [...state.entries].reverse().find((x) => x.kind === 'text')
    const isDuplicate = !!resultText && lastText?.kind === 'text' && lastText.text.trim() === resultText.trim()

    // Token totals + cost. Both engines carry `usage`; Claude also reports
    // `total_cost_usd` directly, while Codex's dollar figure must be estimated
    // from the token counts and the model id seen on `system.init`.
    const usage = (e.usage ?? {}) as Record<string, unknown>
    const tok = (k: string) => (typeof usage[k] === 'number' ? (usage[k] as number) : 0)
    const inputTokens = tok('input_tokens')
    const outputTokens = tok('output_tokens')
    const cacheCreate = tok('cache_creation_input_tokens')
    const cacheRead = tok('cache_read_input_tokens')
    const totalTokens = inputTokens + outputTokens + cacheCreate + cacheRead

    // Claude's `modelUsage` holds running totals of every call (subagents
    // included), so this turn is the difference from the previous result when
    // both share a total: same CLI process, or both CLIs carry totals across
    // resumes (see ./modelUsage). Otherwise the figures already are per-turn.
    let lastSystem: StreamEntry | undefined
    let prevResult: StreamEntry | undefined
    for (let i = state.entries.length - 1; i >= 0 && !prevResult; i--) {
      const x = state.entries[i]
      if (x.kind === 'system' && !lastSystem) lastSystem = x
      if (x.kind === 'result') prevResult = x
    }
    const cliVersion = lastSystem?.kind === 'system' ? lastSystem.cliVersion : undefined
    const model = resultModel(e, state.entries)
    const sameProcess = !!prevResult && !lastSystem
    const prev = prevResult?.kind === 'result' ? prevResult : undefined
    const modelUsage = parseModelUsage(e)
    const reportedCost = typeof e.total_cost_usd === 'number' ? e.total_cost_usd : undefined
    let costUsd = reportedCost
    let turnTokens = totalTokens
    if (modelUsage) {
      const cumulative = sameProcess || (carriesOver(cliVersion) && carriesOver(prev?.cli_version))
      const t = turnTotals(modelUsage, cumulative ? prev?.model_usage : undefined)
      costUsd = t.cost
      turnTokens = t.tokens
    }
    let costEstimated = false
    if (costUsd === undefined && totalTokens > 0) {
      const sys = [...state.entries].reverse().find((x) => x.kind === 'system')
      const modelId = sys?.kind === 'system' ? sys.model : undefined
      costUsd = estimateCost(modelId ?? '', inputTokens, outputTokens, cacheCreate, cacheRead)
      costEstimated = true
    }

    state.entries.push({
      kind: 'result',
      text: isDuplicate ? '' : resultText,
      cost_usd: costUsd,
      cost_estimated: costEstimated,
      total_tokens: turnTokens > 0 ? turnTokens : undefined,
      model_usage: modelUsage ?? (prev?.model_usage && sameProcess ? prev.model_usage : undefined),
      cli_version: cliVersion ?? (sameProcess ? prev?.cli_version : undefined),
      duration_ms: typeof e.duration_ms === 'number' ? e.duration_ms : undefined,
      num_turns: typeof e.num_turns === 'number' ? e.num_turns : undefined,
      is_error: !!e.is_error,
      ...(model ? { model } : {}),
      ...stamp,
    })
    return
  }
}

/** What `scanNewEntries` learned from the entries appended since the last scan. */
export interface EntryScan {
  /** Index to resume the next scan from. */
  next: number
  /** Latest `system` entry's session id / model in the scanned range, if any. */
  sessionId?: string
  model?: string
  /** `result` entries in the scanned range. */
  results: number
}

/**
 * Incrementally scan `entries[from..]` for the session facts the live store
 * mirrors (session id, model, finished-turn count), so a flush costs O(new
 * entries) instead of re-walking the whole transcript. `from` is clamped: the
 * tail may have shrunk (an `ide-context` entry folded into the next user turn).
 * Entries replaced in place are never `system` / `result`, so skipping them is
 * safe.
 */
export function scanNewEntries(entries: readonly StreamEntry[], from: number): EntryScan {
  const out: EntryScan = { next: entries.length, results: 0 }
  for (let i = Math.min(from, entries.length); i < entries.length; i++) {
    const e = entries[i]
    if (e.kind === 'system') {
      if (e.sessionId) out.sessionId = e.sessionId
      if (e.model) out.model = e.model
    } else if (e.kind === 'result') {
      out.results++
    }
  }
  return out
}

/** Sum every input-side token (incl. cache) plus output for one `usage` blob. */
function sumUsage(usage: Record<string, unknown> | undefined): number | null {
  if (!usage || typeof usage !== 'object') return null
  const tok = (k: string) => (typeof usage[k] === 'number' ? (usage[k] as number) : 0)
  const total =
    tok('input_tokens') +
    tok('output_tokens') +
    tok('cache_creation_input_tokens') +
    tok('cache_read_input_tokens')
  return total > 0 ? total : null
}

/**
 * Tokens occupying the context window after a single `assistant` message — its
 * per-API-call `usage` (uncached input + cache read/creation + output). This is
 * the true window occupancy at that point in the turn: the whole prior history
 * rides in as `cache_read_input_tokens`, so the figure grows turn over turn.
 *
 * Deliberately ignores `result` events: in an agentic turn the SDK makes many
 * model calls and the `result` usage is their *cumulative sum*, which massively
 * over-counts the window (and swings with how many tool calls ran). Use
 * `extractTurnTotalTokens` for that cumulative figure instead.
 */
export function extractContextTokens(evt: unknown): number | null {
  if (!evt || typeof evt !== 'object') return null
  const e = evt as Record<string, unknown>
  if (e.type !== 'assistant') return null
  const message = e.message as Record<string, unknown> | undefined
  return sumUsage(message?.usage as Record<string, unknown> | undefined)
}

/**
 * Cumulative token usage for a whole turn, read from the `result` event. Sums
 * across every model call the turn made, so it is *not* a context-window size —
 * use it only as a last-resort occupancy estimate for engines that never emit
 * per-message `assistant` usage.
 */
export function extractTurnTotalTokens(evt: unknown): number | null {
  if (!evt || typeof evt !== 'object') return null
  const e = evt as Record<string, unknown>
  if (e.type !== 'result') return null
  return sumUsage(e.usage as Record<string, unknown> | undefined)
}

/** True when the event is a compaction boundary (context was just shrunk). */
export function isCompactBoundary(evt: unknown): boolean {
  if (!evt || typeof evt !== 'object') return false
  const e = evt as Record<string, unknown>
  return e.type === 'system' && e.subtype === 'compact_boundary'
}

/** Fixed prelude Claude prepends to the post-compaction summary message. */
const COMPACT_PRELUDE = 'This session is being continued from a previous conversation'

/**
 * True when a `type: 'user'` event is actually the post-compaction summary that
 * Claude injects (not something the user typed). Primary signal is the
 * top-level `isCompactSummary` flag the SDK/transcript carries; the fixed text
 * prelude is a fallback for paths that drop the flag.
 */
function isCompactSummaryEvent(e: Record<string, unknown>, rawContent: unknown): boolean {
  if (e.isCompactSummary === true) return true
  const text = typeof rawContent === 'string' ? rawContent : blockText(rawContent)
  return text.trimStart().startsWith(COMPACT_PRELUDE)
}

export function parseStreamLog(raw: string): StreamState | null {
  const lines = raw.split(/\r?\n/).filter((l) => l.trim().length > 0)
  if (lines.length === 0) return null

  let firstNonStderr: string | null = null
  for (const line of lines) {
    if (line.startsWith('[stderr]')) continue
    firstNonStderr = line
    break
  }
  if (!firstNonStderr) return null

  try {
    const head = JSON.parse(firstNonStderr)
    if (!head || typeof head !== 'object' || typeof (head as Record<string, unknown>).type !== 'string') {
      return null
    }
  } catch {
    return null
  }

  return parseStreamLogWindow(lines)
}

/**
 * Where a read of log records stands between calls to `applyLogLines`, so a
 * window can be continued by the records that follow it (a live viewer
 * catching up with the log) exactly as if they had been parsed together.
 */
export interface LogReadCursor {
  /** A per-message `assistant` usage set the context tokens (see below). */
  sawAssistantUsage: boolean
  /** Latest record timestamp seen. */
  lastTs?: number
  /** Typed user messages still waiting for the next timestamp. */
  pendingUsers: Extract<StreamEntry, { kind: 'user' }>[]
}

export function newLogCursor(): LogReadCursor {
  return { sawAssistantUsage: false, pendingUsers: [] }
}

/**
 * Fold log records (`[log:*]`, `[stderr]`, stream-json lines) into `state`.
 * `onRecord` sees every stream-json record applied.
 */
export function applyLogLines(
  state: StreamState,
  lines: string[],
  cur: LogReadCursor,
  onRecord?: (record: unknown) => void,
): void {
  // Reconstruct context-window occupancy the same way the live view does:
  // the LATEST per-message `assistant` usage (newest message = true current
  // window size), reset on compaction, with the cumulative `result` total only
  // as a fallback for engines that never emit per-message usage. A high-water
  // max would stay pinned to an earlier spike after the window shrinks. See
  // `extractContextTokens`.
  // Timestamps: a record without one (Claude's `result`, older logs' typed user
  // messages) borrows the latest one seen — except a typed user message, which
  // predates its turn's first timestamped record by only seconds, so it waits
  // for the NEXT one instead (`pendingUsers`, stamped in place).
  for (const line of lines) {
    const logMatch = line.match(/^\[log:([a-z]+)\]\s?([\s\S]*)$/)
    if (logMatch) {
      pushLogLine(state.entries, logMatch[1], logMatch[2])
      continue
    }
    if (line.startsWith('[stderr]')) {
      state.entries.push({ kind: 'error', text: line.slice('[stderr]'.length).trim() })
      continue
    }
    try {
      const parsed = JSON.parse(line)
      const own = recordTs(parsed)
      const before = state.entries.length
      applyStreamEvent(state, parsed, parsed?.type === 'user' ? undefined : cur.lastTs)
      if (own !== undefined) {
        for (const u of cur.pendingUsers) u.ts = own
        cur.pendingUsers = []
        cur.lastTs = own
      } else {
        for (let i = Math.min(before, state.entries.length) - 1; i < state.entries.length; i++) {
          const x = state.entries[i]
          if (x?.kind === 'user' && x.ts === undefined && !cur.pendingUsers.includes(x)) cur.pendingUsers.push(x)
        }
      }
      if (isCompactBoundary(parsed)) {
        state.contextTokens = 0
        cur.sawAssistantUsage = false
      } else {
        const ctx = extractContextTokens(parsed)
        if (ctx !== null) {
          state.contextTokens = ctx
          cur.sawAssistantUsage = true
        } else if (!cur.sawAssistantUsage) {
          const total = extractTurnTotalTokens(parsed)
          if (total !== null) state.contextTokens = total
        }
      }
      onRecord?.(parsed)
    } catch {
      /* not a stream-json record (a raw stdout line): nothing to show */
    }
  }
}

/**
 * Parse a set of log records into stream state. Pass `cursor` to continue the
 * window later with `applyLogLines`.
 *
 * Unlike `parseStreamLog` this takes records that may be a WINDOW out of the
 * middle/end of a log rather than the whole thing, so it does no "is this really
 * a stream log?" head check and never returns null — the caller already knows.
 *
 * `seedModel` covers what a window structurally cannot see: the model id is
 * announced once in the `system.init` record at the very top of the log, so a
 * tail window has no way to recover it, and without it the context-window limit
 * is unknown. The backend ships that record separately as the page `preamble`.
 *
 * A `tool_result` whose matching `tool_use` fell outside the window simply
 * doesn't attach (`applyStreamEvent` ignores an unknown id) — correct here,
 * since the tool call it belongs to isn't being rendered either.
 */
export function parseStreamLogWindow(
  lines: string[],
  opts?: { seedModel?: string | null; cursor?: LogReadCursor; onRecord?: (record: unknown) => void },
): StreamState {
  const state = createStreamState()
  applyLogLines(state, lines, opts?.cursor ?? newLogCursor(), opts?.onRecord)
  // Latest model id seen on a system.init entry — feeds the context limit.
  for (let i = state.entries.length - 1; i >= 0; i--) {
    const e = state.entries[i]
    if (e.kind === 'system' && e.model) {
      state.model = e.model
      break
    }
  }
  if (!state.model && opts?.seedModel) state.model = opts.seedModel
  // A tail window never sees `system.init`: name the turns after the seed model.
  if (opts?.seedModel) {
    for (const x of state.entries) if (x.kind === 'result' && !x.model) x.model = opts.seedModel
  }
  return state
}

/** Pull just the model id out of a page preamble record, without emitting an entry. */
export function modelFromPreamble(preamble: string | null | undefined): string | null {
  if (!preamble) return null
  try {
    const parsed = JSON.parse(preamble)
    const state = createStreamState()
    applyStreamEvent(state, parsed)
    for (const e of state.entries) if (e.kind === 'system' && e.model) return e.model
  } catch {
    /* not JSON — nothing to recover */
  }
  return null
}

function ideContextLine(it: IdeContextItem): string {
  const verb = it.kind === 'selection' ? 'Selected' : it.kind === 'opened' ? 'Opened' : 'Context'
  return `⊕ ${verb}${it.path ? ` ${it.path}` : ''}${it.detail ? ` ${it.detail}` : ''}`.trimEnd()
}

export function entriesToPlainText(entries: StreamEntry[]): string {
  const parts: string[] = []
  for (const e of entries) {
    switch (e.kind) {
      case 'system':
        parts.push(`▸ session started${e.model ? ` (${e.model})` : ''}`)
        break
      case 'text':
        parts.push(e.text)
        break
      case 'user': {
        const ctx = (e.ideContext ?? []).map(ideContextLine)
        parts.push([...ctx, `> ${e.text}`].join('\n'))
        break
      }
      case 'ide-context':
        for (const it of e.items) parts.push(ideContextLine(it))
        break
      case 'compact':
        parts.push('— context compacted —')
        break
      case 'command': {
        const head = `⌘ ${e.name}${e.args ? ` ${e.args}` : ''}`.trimEnd()
        parts.push(e.stdout ? `${head}\n  → ${e.stdout}` : head)
        break
      }
      case 'injected':
        parts.push(`⋯ ${e.source}${e.label ? `: ${e.label}` : ''}`)
        break
      case 'thinking':
        parts.push(`(thinking) ${e.text}`)
        break
      case 'tool': {
        const inputStr =
          typeof e.input === 'string' ? e.input : JSON.stringify(e.input ?? {})
        const label = e.displayName ? `${e.displayName} (${e.name})` : e.name
        parts.push(`◆ ${e.serverDisplayName ? `${e.serverDisplayName} · ` : ''}${label}(${inputStr.length > 200 ? inputStr.slice(0, 200) + '…' : inputStr})`)
        if (e.result) {
          const head = e.result.content.split('\n').slice(0, 6).join('\n')
          parts.push(`  ${e.result.is_error ? '✗' : '→'} ${head}${
            e.result.content.split('\n').length > 6 ? '\n  …' : ''
          }`)
        }
        break
      }
      case 'result': {
        const dur = e.duration_ms ? `${(e.duration_ms / 1000).toFixed(1)}s` : ''
        const cost = e.cost_usd ? `$${e.cost_usd.toFixed(4)}` : ''
        const turns = e.num_turns ? `${e.num_turns} turns` : ''
        const meta = [dur, turns, cost].filter(Boolean).join(' · ')
        parts.push(`${e.is_error ? '✗ failed' : '✓ done'}${meta ? ' — ' + meta : ''}`)
        if (e.text) parts.push(e.text)
        break
      }
      case 'error':
        parts.push(`[stderr] ${e.text}`)
        break
      case 'log':
        parts.push(`[${e.level}] ${e.text}`)
        break
    }
  }
  return parts.join('\n\n')
}
