<script setup lang="ts">
import { ref, computed, watch, nextTick, onMounted, onBeforeUnmount, toRaw, type Component } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  ChevronRight, Wrench, Sparkles, CheckCircle2, XCircle, Cpu, Brain, AlertTriangle, Info,
  Terminal, FilePen, FilePlus2, FileText, Search, Globe, ListTodo, Archive, Copy, Check,
  Bot, MessageCircleQuestion, Circle, CircleDot, ClipboardList, Server, BookOpen, BellRing, SquareTerminal, Pencil, Clock,
  Loader2,
} from 'lucide-vue-next'
import { entryKey, type ImageAttachment, type StreamEntry } from '@/lib/streamEvents'
import { vMermaid } from '@/lib/mermaid'
import { vCopyCode } from '@/lib/copyCode'
import { diffStats } from '@/lib/diff'
import { toolFileTarget, toolFileTargets, codexEditParts, type DiffPart } from '@/lib/toolFiles'
import IdeContextChip from './IdeContextChip.vue'
import StreamText from './StreamText.vue'
import DiffView from './DiffView.vue'
import { Button, CollapsibleMessage } from '@/components/ui'
import { clockTime, dayDividers, dayKey, dayLabel, fullDateTime, turnDuration } from '@/lib/chatTime'
import { memoByEntry, unseenAtEnds } from '@/lib/entryCache'
import { chunkEntries, type EntryChunk } from '@/lib/entryChunks'
import { visibleInterval } from '@/lib/visibleInterval'
import StreamLogChunk from './StreamLogChunk.vue'
import { intlLocale } from '@/lib/dateValue'
import { shortModelId } from '@/lib/runDisplay'
import MotionCollapse from './run/MotionCollapse.vue'
import CountUp from './run/CountUp.vue'
import StreamStatusLine from './run/StreamStatusLine.vue'
import {
  isFoldableRun, isStep, joinSummary, stepRunAround, stepRunBefore, summarizeTools, type SummaryPart,
} from '@/lib/toolSummary'
import { streamStatus } from '@/lib/streamStatus'
import { dropGroups, markGroup, sweepArrivals, type FoldMark } from '@/lib/chatMotion'
import { motionMs, prefersReducedMotion, trackWindowActivity } from '@/lib/windowActivity'
import { UNFOLD_EVENT } from '@/lib/runViewHelpers'

const { t, locale } = useI18n()

const props = defineProps<{
  entries: StreamEntry[]
  running?: boolean
  /** `skipCache` bypasses the memo for text that is still growing — see below. */
  renderText: (md: string, skipCache?: boolean) => string
  /** Resolve a raw inline-code token to a project file path, or null. */
  fileMatcher?: (raw: string) => string | null
  /** Offer "Edit & resend" on user messages (only where a composer handles `edit-message`). */
  canEditMessages?: boolean
  /** The run is blocked on a permission / question response (announced to screen readers). */
  awaitingInput?: boolean
  /**
   * Identity of the log on screen (the run id). When it changes the per-entry
   * UI state (expanded cards, copy flashes, show-all) is dropped, so one
   * StreamLog reused across runs doesn't accumulate every run's state.
   */
  resetKey?: string | null
  /**
   * Chat motion (the desktop app, the desktop web layout, and the phone layout
   * unless the user asked for reduced motion): new entries rise in while live, details open and
   * close smoothly, a finished run of tool steps folds into a summary line,
   * the running status shows what the agent is doing — see chat-motion.css.
   */
  motion?: boolean
  /** Context tokens for the live status line (with `motion`), when known. */
  statusTokens?: number
}>()

const emit = defineEmits<{
  (e: 'open-file', path: string, line?: number | null): void
  (e: 'open-url', url: string): void
  /** Put a past user message back into the composer, to send as a new one. */
  (e: 'edit-message', text: string, images: ImageAttachment[]): void
}>()

// Every per-entry UI state below (expanded cards, copy flashes, the v-for key)
// is keyed by the entry's stable id, never its index: loading older history
// prepends entries and would otherwise shift the state onto the wrong ones.
// toRaw: the id is written on first use, during render, and must not trigger.
function keyOf(entry: StreamEntry): number {
  return entryKey(toRaw(entry))
}

// Per-entry expand state for compaction-summary dividers (collapsed by default).
const expandedCompacts = ref(new Set<number>())
function toggleCompact(entry: StreamEntry) {
  const k = keyOf(entry)
  const next = new Set(expandedCompacts.value)
  if (next.has(k)) next.delete(k)
  else next.add(k)
  expandedCompacts.value = next
}

// Screen-reader status: a polite live region announcing turn boundaries only —
// never streamed tokens. A result is only spoken when this log saw the run
// running, so opening (or switching to) a finished session stays quiet.
const announcement = ref('')
function announce(msg: string) {
  // Clear first so the same message twice in a row is still spoken.
  announcement.value = ''
  nextTick(() => { announcement.value = msg })
}
let lastResultKey: number | null = null
let sawRunning = !!props.running
watch(() => props.running, (on) => { if (on) sawRunning = true })
watch(
  () => {
    const last = props.entries[props.entries.length - 1]
    return last?.kind === 'result' ? last : null
  },
  (res, prev) => {
    if (!res) return
    const k = keyOf(res)
    if (prev === undefined || k === lastResultKey || !sawRunning) { lastResultKey = k; return }
    lastResultKey = k
    sawRunning = !!props.running
    announce(t(res.is_error ? 'streamLog.announce.turnFailed' : 'streamLog.announce.turnFinished'))
  },
  { immediate: true },
)
watch(
  () => !!props.awaitingInput,
  (on) => { if (on) announce(t('streamLog.announce.awaitingInput')) },
)

// Pull a 1-based line number from a link target like `foo.ts#L635`,
// `foo.ts#L177-L189`, or `foo.ts:635`. Returns null when there's none.
function parseLineRef(ref: string): number | null {
  const m = ref.match(/#L?(\d+)/i) ?? ref.match(/:(\d+)(?:-\d+)?$/)
  return m ? parseInt(m[1], 10) : null
}

// Directive: mark inline `<code>` tokens that name a real project file so they
// render as clickable file links (handled by the container's click listener).
// Bound with the element's HTML (`v-file-links="html"`), it skips the DOM scan
// while neither that nor the matcher changed: a streaming entry's StreamText
// re-renders on every delta, but its HTML only on a reveal tick.
const decorated = new WeakMap<HTMLElement, { html: string; match: StreamLogMatcher }>()
type StreamLogMatcher = ((raw: string) => string | null) | undefined
const vFileLinks = {
  mounted: (el: HTMLElement, b: { value?: string }) => decorateOnce(el, b.value),
  updated: (el: HTMLElement, b: { value?: string }) => decorateOnce(el, b.value),
}

function decorateOnce(el: HTMLElement, html: string | undefined) {
  if (html !== undefined) {
    const last = decorated.get(el)
    if (last && last.html === html && last.match === props.fileMatcher) return
    decorated.set(el, { html, match: props.fileMatcher })
  }
  decorateFileLinks(el)
}

function decorateFileLinks(el: HTMLElement) {
  const match = props.fileMatcher
  if (!match) return
  el.querySelectorAll('code').forEach((code) => {
    if (code.closest('pre')) return // skip multi-line code blocks
    const path = match((code.textContent ?? '').trim())
    if (path) {
      code.classList.add('file-link')
      code.setAttribute('data-file-path', path)
    } else {
      code.classList.remove('file-link')
      code.removeAttribute('data-file-path')
    }
  })
}

function onProseClick(e: MouseEvent) {
  const target = e.target as HTMLElement
  // Inline `<code>` that names a project file.
  const code = target.closest('code.file-link') as HTMLElement | null
  const codePath = code?.getAttribute('data-file-path')
  if (codePath) {
    e.preventDefault()
    emit('open-file', codePath)
    return
  }
  // Markdown link: never let the webview follow it (a relative href blanks the
  // whole SPA). Open project files in the viewer, external URLs in the browser.
  const anchor = target.closest('a') as HTMLAnchorElement | null
  if (anchor) {
    e.preventDefault()
    const href = anchor.getAttribute('href') ?? ''
    if (!href) return
    if (/^(https?:|mailto:)/i.test(href)) {
      emit('open-url', href)
      return
    }
    const path = props.fileMatcher?.(href.replace(/#.*$/, '')) ?? null
    if (path) emit('open-file', path, parseLineRef(href))
  }
}

// Return the file path a tool acts on, or null when the tool isn't file-based.
// Engine-agnostic: Claude's `file_path` and Codex's `fileChange` / `apply_patch`
// payloads both resolve here (see `@/lib/toolFiles`).
function fileTarget(input: unknown): string | null {
  return toolFileTarget(input)
}

// How many *extra* files the same call touches — Codex can patch several files
// in one `fileChange` item, and only the first fits in the header.
function extraFileCount(input: unknown): number {
  return Math.max(toolFileTargets(input).length - 1, 0)
}

// Per-tool visual identity: distinct icon + accent color per tool category,
// so exec/edit/write/read/search stand out and read apart from prose.
interface ToolStyle {
  icon: Component
  iconClass: string
  nameClass: string
  barClass: string // left accent border color
  dot: string // the same colour as a CSS value (timeline dot in skins that draw one)
}

const DEFAULT_TOOL_STYLE: ToolStyle = {
  icon: Wrench,
  iconClass: 'text-indigo-600 dark:text-indigo-400/80',
  nameClass: 'text-indigo-700 dark:text-indigo-300/90',
  barClass: 'border-l-indigo-500/50',
  dot: 'var(--color-indigo-500)',
}

// A tool step's state, drawn on its timeline dot in skins that have one.
// Todo / plan calls show no status in their header, so they never read as pending.
function stepStatus(entry: Extract<StreamEntry, { kind: 'tool' }>): 'done' | 'error' | 'pending' {
  if (entry.result?.is_error) return 'error'
  if (entry.result || isTodoTool(entry.name) || isPlanTool(entry.name)) return 'done'
  return 'pending'
}

function toolStyle(name: string): ToolStyle {
  const n = (name || '').toLowerCase()
  if (n === 'mcp' || n.startsWith('mcp__'))
    return { icon: Server, iconClass: 'text-teal-600 dark:text-teal-400', nameClass: 'text-teal-700 dark:text-teal-300', barClass: 'border-l-teal-500/60', dot: 'var(--color-teal-500)' }
  if (n === 'bash' || n === 'bashoutput' || n === 'killshell' || n === 'killbash')
    return { icon: Terminal, iconClass: 'text-emerald-600 dark:text-emerald-400', nameClass: 'text-emerald-700 dark:text-emerald-300', barClass: 'border-l-emerald-500/60', dot: 'var(--color-emerald-500)' }
  if (n === 'edit' || n === 'multiedit' || n === 'notebookedit')
    return { icon: FilePen, iconClass: 'text-amber-600 dark:text-amber-400', nameClass: 'text-amber-700 dark:text-amber-300', barClass: 'border-l-amber-500/60', dot: 'var(--color-amber-500)' }
  if (n === 'write')
    return { icon: FilePlus2, iconClass: 'text-rose-600 dark:text-rose-400', nameClass: 'text-rose-700 dark:text-rose-300', barClass: 'border-l-rose-500/60', dot: 'var(--color-rose-500)' }
  if (n === 'read')
    return { icon: FileText, iconClass: 'text-sky-600 dark:text-sky-400', nameClass: 'text-sky-700 dark:text-sky-300', barClass: 'border-l-sky-500/60', dot: 'var(--color-sky-500)' }
  if (n === 'grep' || n === 'glob')
    return { icon: Search, iconClass: 'text-violet-600 dark:text-violet-400', nameClass: 'text-violet-700 dark:text-violet-300', barClass: 'border-l-violet-500/60', dot: 'var(--color-violet-500)' }
  if (n === 'webfetch' || n === 'websearch')
    return { icon: Globe, iconClass: 'text-cyan-600 dark:text-cyan-400', nameClass: 'text-cyan-700 dark:text-cyan-300', barClass: 'border-l-cyan-500/60', dot: 'var(--color-cyan-500)' }
  if (n === 'todowrite')
    return { icon: ListTodo, iconClass: 'text-blue-600 dark:text-blue-400', nameClass: 'text-blue-700 dark:text-blue-300', barClass: 'border-l-blue-500/60', dot: 'var(--color-blue-500)' }
  if (n === 'task' || n === 'agent')
    return { icon: Bot, iconClass: 'text-fuchsia-600 dark:text-fuchsia-400', nameClass: 'text-fuchsia-700 dark:text-fuchsia-300', barClass: 'border-l-fuchsia-500/60', dot: 'var(--color-fuchsia-500)' }
  if (n === 'askuserquestion')
    return { icon: MessageCircleQuestion, iconClass: 'text-blue-600 dark:text-blue-400', nameClass: 'text-blue-700 dark:text-blue-300', barClass: 'border-l-blue-500/60', dot: 'var(--color-blue-500)' }
  if (n === 'toolsearch')
    return { icon: Search, iconClass: 'text-teal-600 dark:text-teal-400', nameClass: 'text-teal-700 dark:text-teal-300', barClass: 'border-l-teal-500/60', dot: 'var(--color-teal-500)' }
  if (n === 'exitplanmode')
    return { icon: ClipboardList, iconClass: 'text-indigo-600 dark:text-indigo-400', nameClass: 'text-indigo-700 dark:text-indigo-300', barClass: 'border-l-indigo-500/60', dot: 'var(--color-indigo-500)' }
  return DEFAULT_TOOL_STYLE
}

// Bash-family tools get a dedicated terminal-style renderer (command + output),
// instead of the generic raw-JSON input dump used for other tools.
const BASH_TOOLS = new Set(['bash', 'bashoutput', 'killshell', 'killbash'])
function isBash(name: string): boolean {
  return BASH_TOOLS.has((name || '').toLowerCase())
}

interface BashInfo {
  command: string
  description: string
  timeout?: number
  background: boolean
}

// Normalize a Bash tool `input` (Claude sends an object with command/description;
// Codex sends `{ command }` where command may itself be an object) into the
// fields the terminal card renders. Memoized per input object: the template
// reads bashInfo several times per entry and the entries array is stable.
const bashInfoCache = new WeakMap<object, BashInfo>()
function bashInfo(input: unknown): BashInfo {
  if (input && typeof input === 'object') {
    const hit = bashInfoCache.get(input)
    if (hit) return hit
    const info = computeBashInfo(input)
    bashInfoCache.set(input, info)
    return info
  }
  return computeBashInfo(input)
}
function computeBashInfo(input: unknown): BashInfo {
  if (typeof input === 'string') return { command: input, description: '', background: false }
  if (!input || typeof input !== 'object') return { command: String(input ?? ''), description: '', background: false }
  const obj = input as Record<string, unknown>
  const rawCmd = obj.command ?? obj.cmd ?? obj.shell_command ?? ''
  const command = typeof rawCmd === 'string' ? rawCmd : JSON.stringify(rawCmd, null, 2)
  const description = typeof obj.description === 'string' ? obj.description : ''
  const timeout = typeof obj.timeout === 'number' ? obj.timeout : undefined
  const background = obj.run_in_background === true
  return { command, description, timeout, background }
}

// The header's primary line: purpose (description) when available, else the
// command itself. Shell-management tools (BashOutput / KillShell / KillBash)
// carry no command — they reference a background shell by id — so fall back to
// a readable label instead of showing a blank line.
function bashHeadline(name: string, input: unknown): string {
  const { description, command } = bashInfo(input)
  if (description) return description
  if (command) return command
  const o = asObj(input)
  const shellRef = asStr(o.bash_id) || asStr(o.shell_id)
  const n = (name || '').toLowerCase()
  if (n === 'bashoutput') return shellRef ? t('streamLog.readOutputWithRef', { ref: shellRef }) : t('streamLog.readShellOutput')
  if (n === 'killshell' || n === 'killbash') return shellRef ? t('streamLog.killShellWithRef', { ref: shellRef }) : t('streamLog.killShell')
  return name || t('streamLog.fallbackCommand')
}

// Per-entry "copied" flash for the command copy button.
const copiedCmd = ref<Record<number, boolean>>({})
async function copyCommand(entry: StreamEntry, input: unknown) {
  const k = keyOf(entry)
  try {
    await navigator.clipboard.writeText(bashInfo(input).command)
    copiedCmd.value[k] = true
    setTimeout(() => { copiedCmd.value[k] = false }, 1500)
  } catch {
    // Clipboard denied — ignore silently.
  }
}

// File-editing tools render as a unified diff instead of a raw-JSON dump.
const EDIT_TOOLS = new Set(['edit', 'multiedit', 'write'])
function isEditTool(name: string): boolean {
  return EDIT_TOOLS.has((name || '').toLowerCase())
}

// Extract the before/after pair(s) a file-editing tool changes: Edit → one pair,
// MultiEdit → one per edit, Write → whole content as an all-added block, Codex
// `fileChange` → one per patch hunk, tagged with the file it belongs to.
// Memoized per input object: the template re-reads this while rendering each
// part (to decide where a new per-file heading starts), and parsing a patch on
// every one of those reads would be quadratic for a large diff.
const editPartsCache = new WeakMap<object, DiffPart[]>()
function editParts(name: string, input: unknown): DiffPart[] {
  if (!input || typeof input !== 'object') return []
  const cached = editPartsCache.get(input)
  if (cached) return cached
  const parts = computeEditParts(name, input)
  editPartsCache.set(input, parts)
  return parts
}

function computeEditParts(name: string, input: unknown): DiffPart[] {
  if (!input || typeof input !== 'object') return []
  const obj = input as Record<string, unknown>
  const n = (name || '').toLowerCase()
  const str = (v: unknown): string => (typeof v === 'string' ? v : '')
  if (obj.changes) return codexEditParts(obj)
  if (n === 'edit') {
    const before = str(obj.old_string)
    const after = str(obj.new_string)
    return before || after ? [{ before, after }] : []
  }
  if (n === 'multiedit' && Array.isArray(obj.edits)) {
    return (obj.edits as unknown[])
      .map((e) => (e && typeof e === 'object' ? (e as Record<string, unknown>) : {}))
      .map((e) => ({ before: str(e.old_string), after: str(e.new_string) }))
      .filter((d) => d.before || d.after)
  }
  if (n === 'write') {
    const after = str(obj.content)
    return after ? [{ before: '', after }] : []
  }
  return []
}

// Aggregate +added / −removed across all diff parts for the header badge.
// Memoized per input object: the template reads editStats up to four times per
// entry. Every Edit header renders it (collapsed or not), so it uses the
// count-only `diffStats` — no row objects, shared head/tail trimmed, O(m)
// memory — rather than building a full diff nobody is looking at yet.
const editStatsCache = new WeakMap<object, { added: number; removed: number }>()
function editStats(name: string, input: unknown): { added: number; removed: number } {
  if (!input || typeof input !== 'object') return { added: 0, removed: 0 }
  const hit = editStatsCache.get(input)
  if (hit) return hit
  const stats = editParts(name, input).reduce(
    (acc, p) => {
      const d = diffStats(p.before, p.after)
      return { added: acc.added + d.added, removed: acc.removed + d.removed }
    },
    { added: 0, removed: 0 },
  )
  editStatsCache.set(input, stats)
  return stats
}

// Small helpers for structured tool inputs below.
function asObj(v: unknown): Record<string, unknown> {
  return v && typeof v === 'object' ? (v as Record<string, unknown>) : {}
}
function asStr(v: unknown): string {
  return typeof v === 'string' ? v : ''
}

// --- Agent (Task): a delegated sub-agent run --------------------------------
function isAgentTool(name: string): boolean {
  const n = (name || '').toLowerCase()
  return n === 'task' || n === 'agent'
}
function agentInfo(input: unknown): { subagent: string; description: string; prompt: string } {
  const o = asObj(input)
  return { subagent: asStr(o.subagent_type), description: asStr(o.description), prompt: asStr(o.prompt) }
}

// --- AskUserQuestion --------------------------------------------------------
interface AskOption { label: string; description: string }
interface AskQuestion { question: string; header: string; multiSelect: boolean; options: AskOption[] }
function isAskUserTool(name: string): boolean {
  return (name || '').toLowerCase() === 'askuserquestion'
}
function askQuestions(input: unknown): AskQuestion[] {
  const raw = asObj(input).questions
  if (!Array.isArray(raw)) return []
  return raw.map((q) => {
    const qo = asObj(q)
    const options = Array.isArray(qo.options)
      ? (qo.options as unknown[]).map((x) => ({ label: asStr(asObj(x).label), description: asStr(asObj(x).description) })).filter((x) => x.label)
      : []
    return { question: asStr(qo.question), header: asStr(qo.header), multiSelect: qo.multiSelect === true, options }
  })
}

// --- ToolSearch -------------------------------------------------------------
function isToolSearchTool(name: string): boolean {
  return (name || '').toLowerCase() === 'toolsearch'
}
function toolSearchQuery(input: unknown): string {
  return asStr(asObj(input).query)
}

// --- TodoWrite --------------------------------------------------------------
interface TodoItem { content: string; status: string }
function isTodoTool(name: string): boolean {
  return (name || '').toLowerCase() === 'todowrite'
}
function todoItems(input: unknown): TodoItem[] {
  const raw = asObj(input).todos
  if (!Array.isArray(raw)) return []
  return (raw as unknown[]).map((t) => ({ content: asStr(asObj(t).content), status: asStr(asObj(t).status) || 'pending' }))
}
function todoStats(input: unknown): { done: number; total: number } {
  const items = todoItems(input)
  return { done: items.filter((t) => t.status === 'completed').length, total: items.length }
}

// --- Web (fetch/search): render the fetched content as markdown -------------
function isWebTool(name: string): boolean {
  const n = (name || '').toLowerCase()
  return n === 'webfetch' || n === 'websearch'
}

// --- MCP --------------------------------------------------------------------
function isMcpTool(name: string): boolean {
  const n = (name || '').toLowerCase()
  return n === 'mcp' || n.startsWith('mcp__')
}
function titleCaseWords(raw: string): string {
  return raw
    .replace(/[_-]+/g, ' ')
    .replace(/\s+/g, ' ')
    .trim()
    .replace(/\b\w/g, (m) => m.toUpperCase())
}
function mcpRawParts(name: string): { server: string; action: string } {
  const parts = (name || '').split('__')
  if (parts.length >= 3 && parts[0].toLowerCase() === 'mcp') {
    return { server: parts[1], action: parts.slice(2).join('__') }
  }
  return { server: '', action: '' }
}
function mcpServerLabel(entry: Extract<StreamEntry, { kind: 'tool' }>): string {
  const inputServer = asStr(asObj(entry.input).serverName)
  return entry.serverDisplayName || inputServer || mcpRawParts(entry.name).server || 'MCP'
}
function mcpActionLabel(entry: Extract<StreamEntry, { kind: 'tool' }>): string {
  if (entry.displayName) return entry.displayName
  const inputTool = asStr(asObj(entry.input).toolName)
  const rawAction = inputTool || mcpRawParts(entry.name).action
  return rawAction ? titleCaseWords(rawAction) : t('streamLog.mcpRequest')
}
function mcpSummary(entry: Extract<StreamEntry, { kind: 'tool' }>): string {
  const input = asObj(entry.input)
  const message = asStr(input.message)
  if (message) return message
  const questions = input.questions
  if (Array.isArray(questions)) {
    const first = asStr(asObj(questions[0]).question)
    if (first) return first
  }
  return asStr(input.mode) || previewInput(entry.input)
}

// --- ExitPlanMode: Claude presenting a plan to leave plan mode --------------
// Render the proposed plan as markdown, not a raw tool-input dump.
function isPlanTool(name: string): boolean {
  return (name || '').toLowerCase() === 'exitplanmode'
}
function planContent(input: unknown): string {
  return asStr(asObj(input).plan)
}

// Only overly long user messages get collapsed; assistant replies always render
// in full. The most recent user turn is what the user is actively working with,
// so it stays expanded — older user turns collapse if they overflow.
const lastUserKey = computed(() => {
  for (let i = props.entries.length - 1; i >= 0; i--) {
    if (props.entries[i].kind === 'user') return keyOf(props.entries[i])
  }
  return -1
})

const expanded = ref<Record<number, boolean>>({})

// ── Chat motion (`motion`) ──────────────────────────────────────────────────
// What arrived while the reader watched, decided as entries are first seen
// (the watch below), never for history rendered when a run is opened or
// switched to. Plain sets, not reactive: an entry reads them once, when it
// first renders, and its attribute may linger harmlessly afterwards (the
// animation it started doesn't replay).
// - `enterKeys`: entries that rise in (`data-enter`), by when they arrived; a
//   user bubble slides up. Each key is dropped once well past its animation.
// - `liveTools`: tool calls seen pending while live (`data-live`): their check
//   pops when they finish, an Edit's +/− counts count up and its diff staggers
//   (once: `diffStaggered` records the diffs that already did).
const enterKeys = new Map<number, number>()
const liveTools = new Set<number>()
const diffStaggered = new Set<number>()
/** Bulk arrivals (a page of history, a reload) are not "live" arrivals. */
const LIVE_BATCH_MAX = 10
/** An entry keeps `data-enter` this long: past its rise, before any re-render could replay it. */
const ENTER_KEEP_MS = 1000
/** A pass has run for the log on screen (the first one renders history). */
let motionPrimed = false
let lastSeenLength = 0
let enterSweep: ReturnType<typeof setTimeout> | undefined

function sweepEnterKeys() {
  enterSweep = undefined
  const next = sweepArrivals(enterKeys, performance.now(), ENTER_KEEP_MS)
  if (next !== null) enterSweep = setTimeout(sweepEnterKeys, next)
}
// Folded step groups: entry key → its group (the head entry carries the
// summary), and whether each group (by head key) is open. Per-key reactive
// records, like `expanded`, so a fold re-renders only the entries it touches.
const foldOf = ref<Record<number, FoldMark>>({})
const groupOpen = ref<Record<number, boolean>>({})
/** "Show in chat" opened a group: skip its transition so the scroll lands. */
const foldInstant = ref(false)
if (props.motion) trackWindowActivity()

function motionPass(list: readonly StreamEntry[], unseen: number[]) {
  // `unseenAtEnds` lists the unseen head (ascending from 0), then the tail.
  let h = 0
  while (h < unseen.length && unseen[h] === h) h++
  let head = unseen.slice(0, h)
  let tail = unseen.slice(h)
  // A log that was empty: what lands first is new, unless it is a bulk load.
  if (motionPrimed && lastSeenLength === 0 && tail.length === 0 && head.length <= 2) {
    tail = head
    head = []
  }
  const live = motionPrimed && tail.length > 0 && tail.length <= LIVE_BATCH_MAX
  if (live) {
    const now = performance.now()
    for (const i of tail) {
      const e = list[i]
      const k = keyOf(e)
      if (e.kind === 'user') enterKeys.set(k, now)
      else if (props.running) {
        enterKeys.set(k, now)
        if (e.kind === 'tool' && !e.result) liveTools.add(k)
      }
    }
    if (enterKeys.size && enterSweep === undefined) enterSweep = setTimeout(sweepEnterKeys, ENTER_KEEP_MS)
  }
  // A step run is finished once a chat entry follows it: fold it then.
  for (const i of unseen) {
    if (i > 0 && !isStep(list[i]) && isStep(list[i - 1])) {
      const run = stepRunBefore(list, i)
      if (run) foldRun(list, run.start, run.end, live && tail.includes(i))
    }
  }
  // History prepended in front of a run that was cut at the window's edge.
  if (h > 0 && h < list.length && isStep(list[h])) {
    const run = stepRunAround(list, h)
    if (run) foldRun(list, run.start, run.end, false)
  }
  motionPrimed = true
  lastSeenLength = list.length
}

function foldRun(list: readonly StreamEntry[], start: number, end: number, animate: boolean) {
  const keys = list.slice(start, end).map(keyOf)
  const head = keys[0]
  if (foldOf.value[head]?.role === 'head') return
  // Older history prepended in front of a run cut at the window's edge: the
  // run was folded from its first visible entry. Replace that group, and keep
  // it as the reader left it (open or closed).
  const wasOpen = dropGroups(foldOf.value, groupOpen.value, keys)
  if (!isFoldableRun(list, start, end, (e) => !!expanded.value[keyOf(e as StreamEntry)])) return
  markGroup(foldOf.value, keys, summarizeTools(list.slice(start, end)))
  if (wasOpen !== undefined || !animate) {
    groupOpen.value[head] = !!wasOpen
    return
  }
  // Rendered open first (the rows were plain until now), then closed on a
  // later frame, so the fold transitions instead of snapping shut.
  groupOpen.value[head] = true
  requestAnimationFrame(() => requestAnimationFrame(() => {
    if (foldOf.value[head]) groupOpen.value[head] = false
  }))
}

function toggleGroup(head: number) {
  groupOpen.value[head] = !groupOpen.value[head]
}

function groupSummary(parts: readonly SummaryPart[] | undefined): string {
  const list = (parts ?? []).map((p) => t(`streamLog.group.${p.category === 'todo' ? 'other' : p.category}`, { n: p.count }, p.count))
  return joinSummary(list, t('streamLog.group.separator'), (l) => t('streamLog.group.summary', { list: l }))
}

// "Show in chat" landed on a folded step (`revealAndFlash`): open its group.
function onUnfold(e: Event) {
  const el = (e.target as HTMLElement | null)?.closest?.('[data-tool-id]')
  const id = el?.getAttribute('data-tool-id')
  if (!id) return
  const entry = props.entries.find((x) => x.kind === 'tool' && x.id === id)
  const mark = entry ? foldOf.value[keyOf(entry)] : undefined
  if (!mark) return
  foldInstant.value = true
  groupOpen.value[mark.head] = true
  requestAnimationFrame(() => requestAnimationFrame(() => { foldInstant.value = false }))
}

// Memo deps / attributes of an entry for the motion above.
function foldDep(k: number): unknown {
  const m = foldOf.value[k]
  return m ? `${m.role}:${groupOpen.value[m.head] ? 1 : 0}` : ''
}
function motionAttrs(entry: StreamEntry, k: number): Record<string, unknown> {
  const m = foldOf.value[k]
  return {
    'data-enter': enterKeys.has(k) ? (entry.kind === 'user' ? 'bubble' : 'rise') : undefined,
    'data-live': liveTools.has(k) ? '' : undefined,
    'data-fold': m ? (groupOpen.value[m.head] ? 'open' : 'closed') : undefined,
    'data-fold-role': m?.role,
  }
}

// A tool card's initial open state is decided the first time its entry is
// seen. Only the unseen entries at either end are visited (`unseenAtEnds`) —
// that is where new ones arrive — rather than the whole log on every flush.
const seenKeys = new Set<number>()
// Bumped when `resetKey` changes; a memo dependency of every entry, so the new
// log never reuses a cached entry rendered with the old state (or an image
// object URL revoked since).
const resetEpoch = ref(0)
let lastResetKey = props.resetKey
watch(
  [() => props.entries, () => props.entries.length, () => props.resetKey],
  () => {
    if (props.resetKey !== lastResetKey) {
      lastResetKey = props.resetKey
      resetEntryState()
    }
    const list = props.entries
    const unseen = unseenAtEnds(list, (e) => seenKeys.has(keyOf(e)))
    for (const i of unseen) {
      const e = list[i]
      const k = keyOf(e)
      seenKeys.add(k)
      if (e.kind !== 'tool') continue
      if (expanded.value[k] === undefined) {
        // Plans are meant to be read — show them open; other tools start collapsed
        // unless they errored.
        expanded.value[k] = isPlanTool(e.name) || !!e.result?.is_error
      }
    }
    if (props.motion) motionPass(list, unseen)
  },
  { immediate: true }
)

function toggle(entry: StreamEntry) {
  const k = keyOf(entry)
  expanded.value[k] = !expanded.value[k]
}

// A thinking step opens from its one-line preview (Tahoe) to the full text.
// That is the same element re-wrapping, not a body appearing, so with `motion`
// its height is tweened between the two sizes it measures.
function toggleThinking(entry: StreamEntry, e: MouseEvent) {
  const body = e.currentTarget as HTMLElement | null
  if (!props.motion || !body || typeof body.animate !== 'function' || prefersReducedMotion()) {
    toggle(entry)
    return
  }
  const from = body.offsetHeight
  toggle(entry)
  nextTick(() => {
    const to = body.offsetHeight
    if (Math.abs(to - from) < 2) return
    body.animate(
      [{ height: `${from}px`, overflow: 'hidden' }, { height: `${to}px`, overflow: 'hidden' }],
      { duration: motionMs('--motion-base', 240), easing: 'cubic-bezier(0.2, 0.7, 0.2, 1)' },
    )
  })
}

// ── Another log on screen ───────────────────────────────────────────────────
// (`resetKey` changed — see the watch above.)
function resetEntryState() {
  expanded.value = {}
  expandedCompacts.value = new Set()
  copiedCmd.value = {}
  fullOutput.value = new Set()
  seenKeys.clear()
  enterKeys.clear()
  liveTools.clear()
  diffStaggered.clear()
  runningSeenAt = props.running ? Date.now() : 0
  foldOf.value = {}
  groupOpen.value = {}
  motionPrimed = false
  lastSeenLength = 0
  prevChunks = []
  revokeImageUrls()
  resetEpoch.value++
}

// ── Large tool output ───────────────────────────────────────────────────────
// A tool can return megabytes (a big file Read, a verbose command), and a
// whitespace-pre-wrap <pre> makes the browser lay out every line of it. Show
// the head and let the reader ask for the rest; the copy action (if any) still
// works on the full text.
const OUTPUT_PREVIEW_CHARS = 50_000
const fullOutput = ref(new Set<number>())
function outputClipped(entry: StreamEntry, text: string): boolean {
  return text.length > OUTPUT_PREVIEW_CHARS && !fullOutput.value.has(keyOf(entry))
}
function outputText(entry: StreamEntry, text: string): string {
  return outputClipped(entry, text) ? text.slice(0, OUTPUT_PREVIEW_CHARS) + '\n…' : text
}
// One "show all" per entry: it reveals the entry's input and output alike.
function showFullOutput(entry: StreamEntry) {
  const next = new Set(fullOutput.value)
  next.add(keyOf(entry))
  fullOutput.value = next
}
function formatSize(chars: number): string {
  if (chars < 1_000_000) return `${Math.round(chars / 1000)} KB`
  return `${(chars / 1_000_000).toFixed(1)} MB`
}

// A run of user text: either plain prose or an `@file` mention that resolves to
// a real project file (and is therefore clickable to open in the viewer).
interface TextSegment {
  text: string
  path?: string
}

// Clickable file token in a user message, matched as either:
//   1. A backticked absolute path — `/Users/.../file.md` — produced by the
//      drag-drop composer's file-attachment block. Always clickable.
//   2. An `@`-mention — `@src/foo.ts` — clickable only when fileMatcher resolves
//      it to an actual project file.
const FILE_TOKEN_RE = /`(\/[^`\n]+)`|@(\S+)/g

// Split a user message into plain + clickable segments. Backticked absolute
// paths (dropped-file attachments) become links regardless of the project;
// `@tokens` become links only when they resolve to a project file. Everything
// else (emails, `@` in prose, unknown paths) stays plain text.
function userSegments(text: string): TextSegment[] {
  const match = props.fileMatcher
  const segs: TextSegment[] = []
  let last = 0
  FILE_TOKEN_RE.lastIndex = 0
  let m: RegExpExecArray | null
  while ((m = FILE_TOKEN_RE.exec(text))) {
    // Branch 1: backticked absolute path — attachment reference, always linked.
    if (m[1] !== undefined) {
      if (m.index > last) segs.push({ text: text.slice(last, m.index) })
      segs.push({ text: m[1], path: m[1] })
      last = m.index + m[0].length
      continue
    }
    // Branch 2: `@`-mention — link only when it resolves to a project file.
    const raw = m[2]
    if (!match) continue
    // Keep trailing punctuation (`,` `.` `)`…) outside the link, matching how
    // fileMatcher itself trims it when resolving the path.
    const core = raw.replace(/[)\].,:;'"`]+$/, '')
    const path = match(core)
    if (!path) continue
    if (m.index > last) segs.push({ text: text.slice(last, m.index) })
    segs.push({ text: '@' + core, path })
    const trailing = raw.slice(core.length)
    if (trailing) segs.push({ text: trailing })
    last = m.index + m[0].length
  }
  if (last < text.length) segs.push({ text: text.slice(last) })
  return segs.length ? segs : [{ text }]
}

function previewInput(input: unknown): string {
  if (input == null) return ''
  if (typeof input === 'string') return input
  if (typeof input === 'object') {
    const obj = input as Record<string, unknown>
    const preferred = ['file_path', 'path', 'command', 'pattern', 'query', 'url']
    for (const k of preferred) {
      if (typeof obj[k] === 'string') return obj[k] as string
    }
    const json = JSON.stringify(obj)
    return json.length > 80 ? json.slice(0, 80) + '…' : json
  }
  return String(input)
}

// Memoized per input object: the template reads it up to four times per
// expanded card (text, clip check, size), and a large input stringifies slowly.
const prettyInputCache = new WeakMap<object, string>()
function prettyInput(input: unknown): string {
  if (input == null) return ''
  if (typeof input === 'string') return input
  if (typeof input === 'object') {
    const hit = prettyInputCache.get(input)
    if (hit !== undefined) return hit
  }
  let out: string
  try {
    out = JSON.stringify(input, null, 2)
  } catch {
    out = String(input)
  }
  if (typeof input === 'object') prettyInputCache.set(input, out)
  return out
}

// Muted badge colors per diagnostic level — calm, not alarming.
function logBadgeClass(level: string): string {
  switch (level) {
    case 'warn': return 'text-warning bg-warning/10'
    case 'error': return 'text-destructive bg-destructive/10'
    case 'debug':
    case 'trace': return 'text-subtle-foreground bg-foreground/5'
    default: return 'text-info bg-info/10'
  }
}

function formatDuration(ms?: number): string {
  if (!ms) return ''
  if (ms < 1000) return `${ms}ms`
  return `${(ms / 1000).toFixed(1)}s`
}

function formatTokens(n?: number): string {
  if (!n) return '0'
  if (n < 1000) return String(n)
  if (n < 1_000_000) return `${(n / 1000).toFixed(1)}k`
  return `${(n / 1_000_000).toFixed(2)}M`
}

// ── Timestamps ──────────────────────────────────────────────────────────────
// Each user message shows its send time, each finished turn a meta line
// (model · finish time · duration), and a divider marks every calendar-day
// change between messages. Only chat entries carry a divider: a tool step
// keeps its place in the (Tahoe) step timeline.
const DIVIDER_KINDS = new Set<StreamEntry['kind']>(['user', 'text', 'result'])
// Re-run on every flush, so each entry's key/time/day is derived once and
// cached on the entry object rather than rebuilt (a Date per entry) each time.
const dividerItem = memoByEntry((e: StreamEntry) => {
  const ts = DIVIDER_KINDS.has(e.kind) ? (e as { ts?: number }).ts : undefined
  return { key: keyOf(e), ts, day: ts === undefined ? undefined : dayKey(ts) }
})

// ── Chunked rendering ───────────────────────────────────────────────────────
// The entries render in fixed-size chunks (`StreamLogChunk`), each re-rendered
// only when its own entries (or state they read) changed: a streamed flush
// then costs the live chunk, not a walk over every entry of a long run. The
// chunk list itself is rebuilt per flush but reuses every chunk whose entries
// are still the same objects (see `chunkEntries`).
const CHUNK_SIZE = 50
let prevChunks: EntryChunk<StreamEntry>[] = []
const chunks = computed(() => {
  void resetEpoch.value // another log: chunk it anew
  // Spread: one iteration dependency on the (shallow-reactive) array, which
  // any slot write triggers, instead of one per index.
  const next = chunkEntries([...props.entries], prevChunks, CHUNK_SIZE)
  prevChunks = next
  return next
})

// Day dividers per chunk, each continuing from the day the chunks before it
// ended on. Kept per chunk `items` array (and that day), so a settled chunk's
// map — a prop of its StreamLogChunk — keeps its identity across flushes.
const chunkDividerCache = new WeakMap<readonly StreamEntry[], { prevDay: number | null; map: Map<number, number> }>()
const chunkLastDay = new WeakMap<readonly StreamEntry[], number | null>()
function lastDayOf(items: readonly StreamEntry[]): number | null {
  let day = chunkLastDay.get(items)
  if (day !== undefined) return day
  day = null
  for (let i = items.length - 1; i >= 0 && day === null; i--) day = dividerItem(items[i]).day ?? null
  chunkLastDay.set(items, day)
  return day
}
const chunkDividers = computed(() => {
  const out = new Map<number, Map<number, number>>()
  let prevDay: number | null = null
  for (const c of chunks.value) {
    let hit = chunkDividerCache.get(c.items)
    if (!hit || hit.prevDay !== prevDay) {
      hit = { prevDay, map: dayDividers(c.items.map(dividerItem), prevDay) }
      chunkDividerCache.set(c.items, hit)
    }
    out.set(c.key, hit.map)
    prevDay = lastDayOf(c.items) ?? prevDay
  }
  return out
})
const NO_DIVIDERS: ReadonlyMap<number, number> = new Map()

// "Today" / "Yesterday" must roll over at midnight on a log left open. Only
// while the window is visible: it catches up the moment it is shown again.
const todayKey = ref(dayKey(Date.now()))
const stopDayTimer = visibleInterval(() => { todayKey.value = dayKey(Date.now()) }, 60_000)

const bcp47 = computed(() => intlLocale(locale.value))

// Memo dep for an entry's divider: its time, and today's date while it has
// one (the label is relative). Empty when the entry has no divider.
function dividerDep(entry: StreamEntry, dividers: ReadonlyMap<number, number>): string {
  const ts = dividers.get(keyOf(entry))
  return ts === undefined ? '' : `${ts}:${todayKey.value}`
}

// ── Attached images ─────────────────────────────────────────────────────────
// A user image arrives as base64. Bound as a `data:` URL, the full base64 text
// is rebuilt into a new string on every render of the entry and the browser
// keeps its own decoded copy of that URL; a Blob object URL is decoded once
// and referenced by a short handle. Revoked with the log (reset / unmount).
const imageUrls = new Map<ImageAttachment, string>()
function imageSrc(img: ImageAttachment): string {
  const hit = imageUrls.get(img)
  if (hit) return hit
  let url: string
  try {
    const bin = atob(img.data)
    const bytes = new Uint8Array(bin.length)
    for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i)
    url = URL.createObjectURL(new Blob([bytes], { type: img.media_type }))
  } catch {
    return `data:${img.media_type};base64,${img.data}`
  }
  imageUrls.set(img, url)
  return url
}
function revokeImageUrls() {
  for (const url of imageUrls.values()) URL.revokeObjectURL(url)
  imageUrls.clear()
}

function dividerLabel(ts: number): string {
  const label = dayLabel(ts, Date.now(), bcp47.value)
  if (label.kind === 'today') return t('streamLog.today')
  if (label.kind === 'yesterday') return t('streamLog.yesterday')
  return label.text
}

function fullTime(ts: number): string {
  return fullDateTime(ts, bcp47.value)
}

async function copyUserText(entry: StreamEntry) {
  if (entry.kind !== 'user') return
  const k = keyOf(entry)
  try {
    await navigator.clipboard.writeText(entry.text)
    copiedCmd.value[k] = true
    setTimeout(() => { copiedCmd.value[k] = false }, 1500)
  } catch {
    // Clipboard denied — ignore silently.
  }
}

const lastEntryIsResult = computed(() => {
  const last = props.entries[props.entries.length - 1]
  return last?.kind === 'result'
})

// ── Live status line (`motion`) ─────────────────────────────────────────────
// What the turn is doing (from the last entry), and since when: the time of
// the user message that started this turn, else when this log first saw the
// run running (a turn the conductor started has no user message of its own —
// a `result` ends the previous turn first). Reset with the log on screen
// (`resetEntryState`), so switching between two running runs never carries
// the other one's time over.
let runningSeenAt = 0
const mountedAt = Date.now()
watch(() => props.running, (on) => {
  if (on && !runningSeenAt) runningSeenAt = Date.now()
  else if (!on) runningSeenAt = 0
}, { immediate: true })
const liveStatus = computed(() => {
  if (!props.motion || !props.running) return null
  const list = props.entries
  let userTs = 0
  for (let i = list.length - 1; i >= 0; i--) {
    const e = list[i]
    if (e.kind === 'result') break
    if (e.kind === 'user') { userTs = e.ts ?? 0; break }
  }
  const status = streamStatus(list[list.length - 1], !!props.awaitingInput)
  return { ...status, since: userTs || runningSeenAt || mountedAt }
})

// --- Entry height measurement (feeds `content-visibility`) ------------------
// An entry may only be skipped off-screen once we know how tall it really is;
// see the `.stream-entry[data-measured]` rule. One shared ResizeObserver across
// every StreamLog instance measures each entry while it is rendered and records
// that height on the element itself, so the placeholder it leaves behind is the
// exact size it occupied — scrollHeight then stays put as entries scroll in and
// out, and re-reading a long run no longer jumps.
const measuredHeights = new WeakMap<Element, number>()

// Skipped entries report their placeholder height, not a new measurement —
// writing that back would slowly drift the reserved size. Re-measure only what
// is actually being rendered.
function isRendering(el: HTMLElement): boolean {
  if (!el.hasAttribute('data-measured')) return true
  if (typeof el.checkVisibility !== 'function') return true
  return el.checkVisibility({ contentVisibilityAuto: true } as CheckVisibilityOptions)
}

// Skipping is not free while scrolling: an entry that comes back into view has
// to be laid out and painted from scratch inside that frame. Scrolling past
// content that is already laid out costs nothing but a paint — so an entry only
// earns its keep if it is big enough that NOT holding it laid out is a real
// saving. Small entries (the one-line tool headers that make up most of a run)
// stay rendered, which is what keeps scrolling smooth; the rare huge entry (a
// long diff, a wall of markdown) is still skipped, and that's where the layout
// cost of a long run actually lives.
const SKIP_MIN_HEIGHT = 1200

// Measurements are applied on the next frame, not inside the observer callback:
// toggling `data-measured` changes the entry's layout (content-visibility), and
// doing that within the callback makes the browser defer the remaining
// notifications and log "ResizeObserver loop completed with undelivered
// notifications".
const pendingHeights = new Map<HTMLElement, number>()
let applyFrame = 0

function applyPendingHeights() {
  applyFrame = 0
  for (const [el, h] of pendingHeights) {
    if (!el.isConnected) continue
    if (h < SKIP_MIN_HEIGHT) {
      // Shrank below the threshold (a tool card collapsed, say): stop
      // skipping it rather than leaving a stale reservation behind.
      el.removeAttribute('data-measured')
      continue
    }
    el.style.setProperty('--stream-entry-h', `${Math.round(h)}px`)
    el.setAttribute('data-measured', '')
  }
  pendingHeights.clear()
}

const entrySizeObserver =
  typeof ResizeObserver === 'undefined'
    ? null
    : new ResizeObserver((records) => {
        for (const rec of records) {
          const el = rec.target as HTMLElement
          const h = rec.borderBoxSize?.[0]?.blockSize ?? rec.contentRect.height
          if (h <= 0) continue
          const prev = measuredHeights.get(el)
          if (prev !== undefined && Math.abs(prev - h) < 1) continue
          if (!isRendering(el)) continue
          measuredHeights.set(el, h)
          pendingHeights.set(el, h)
        }
        if (pendingHeights.size && !applyFrame) applyFrame = requestAnimationFrame(applyPendingHeights)
      })

// Entries mounted by THIS log, so a width change can invalidate their heights.
const observedEntries = new Set<HTMLElement>()

const vEntrySize = {
  mounted: (el: HTMLElement) => {
    observedEntries.add(el)
    entrySizeObserver?.observe(el)
  },
  unmounted: (el: HTMLElement) => {
    observedEntries.delete(el)
    pendingHeights.delete(el)
    entrySizeObserver?.unobserve(el)
  },
}

// A narrower column re-wraps text, so every measurement taken at the old width
// is stale — but a skipped entry is never laid out again, so it would keep
// reserving its old height and resize the moment it scrolls back into view.
// Drop the measurements on a width change: each entry renders normally until it
// has been measured again. Debounced, so dragging the split doesn't re-measure
// on every intermediate pixel.
const rootEl = ref<HTMLElement | null>(null)
let lastWidth = 0
let invalidateTimer: ReturnType<typeof setTimeout> | undefined
let widthObserver: ResizeObserver | null = null

function invalidateMeasurements() {
  pendingHeights.clear()
  for (const el of observedEntries) {
    el.removeAttribute('data-measured')
    measuredHeights.delete(el)
  }
}

onMounted(() => {
  const el = rootEl.value
  if (!el || typeof ResizeObserver === 'undefined') return
  lastWidth = el.clientWidth
  widthObserver = new ResizeObserver(() => {
    const w = rootEl.value?.clientWidth ?? 0
    if (!w || Math.abs(w - lastWidth) < 1) return
    lastWidth = w
    clearTimeout(invalidateTimer)
    invalidateTimer = setTimeout(invalidateMeasurements, 150)
  })
  widthObserver.observe(el)
})

// Memo dep for markdown output: `renderText` falls back to escaped plain text
// until markdown-it has loaded, and frozen entries would otherwise keep that
// fallback forever. Calling it here tracks whatever reactive state it reads
// (the renderer's readiness), so this ticks once when that changes.
let rendererEpoch = 0
const renderEpoch = computed(() => {
  props.renderText('')
  return ++rendererEpoch
})

onBeforeUnmount(() => {
  clearTimeout(enterSweep)
  stopDayTimer()
  revokeImageUrls()
  widthObserver?.disconnect()
  widthObserver = null
  clearTimeout(invalidateTimer)
  for (const el of observedEntries) entrySizeObserver?.unobserve(el)
  observedEntries.clear()
})

// The v-memo deps of an entry (see StreamLogChunk). They list every reactive
// value this entry's markup reads:
// - the entry (replaced, never mutated, on a delta or a tool result) and its
//   late-attached result;
// - the per-entry toggle / flash / collapse / show-all state;
// - `fileMatcher` (the project file list loads after the first render; file
//   links must appear once it does);
// - `renderEpoch` (markdown-it finished loading: re-render the plain-text
//   fallback entries rendered before it);
// - the text entry being streamed re-renders per delta, but that only patches
//   its StreamText child, which owns the typewriter reveal and re-parses
//   markdown on a reveal tick alone;
// - a user turn's index (`data-user-turn`; a history prepend shifts it
//   without touching the entry) and whether it is the latest turn (that one
//   never collapses);
// - whether a user message offers "Edit & resend" (`canEditMessages`);
// - the day divider (its time, plus today's date for Today/Yesterday) and the
//   locale (every t() label and formatted time);
// - `resetEpoch` (another log: never reuse an entry rendered for the old one).
function entryMemo(entry: StreamEntry, index: number, dividers: ReadonlyMap<number, number>): unknown[] {
  const k = keyOf(entry)
  const user = entry.kind === 'user'
  return [
    entry, user && props.canEditMessages, toolResult(entry), expanded.value[k], expandedCompacts.value.has(k),
    copiedCmd.value[k], fullOutput.value.has(k), props.fileMatcher, renderEpoch.value, user ? index : -1,
    user && k === lastUserKey.value, dividerDep(entry, dividers), locale.value, resetEpoch.value,
    props.motion && foldDep(k),
  ]
}

// The entry wrapper's attributes. `data-user-turn` marks the reader's
// landmarks: the turn navigator in RunView walks these to jump between the
// user's own messages. `data-tool-id` anchors a tool step for the Bash
// panel's "Show in chat". `data-step` / `data-status` / `--step-color` feed
// the timeline skins.
function entryAttrs(entry: StreamEntry, index: number): Record<string, unknown> {
  return {
    ...(props.motion ? motionAttrs(entry, keyOf(entry)) : {}),
    'data-entry': '',
    'data-user-turn': entry.kind === 'user' ? index : undefined,
    'data-tool-id': entry.kind === 'tool' ? entry.id : undefined,
    'data-step': entry.kind === 'tool' || entry.kind === 'thinking' ? entry.kind : undefined,
    'data-empty': entry.kind === 'thinking' && !entry.text.trim() ? '' : undefined,
    style: entry.kind === 'tool' ? { '--step-color': entry.result?.is_error ? 'hsl(var(--destructive))' : toolStyle(entry.name).dot } : undefined,
    'data-status': entry.kind === 'tool' ? stepStatus(entry) : undefined,
  }
}

// A tool result attaches to its entry AFTER the tool call is first rendered
// (same object, mutated in place). v-memo compares by reference, so we surface
// it as an explicit memo dependency — this is the one in-place mutation an
// otherwise-finalized entry undergoes.
function toolResult(e: StreamEntry): unknown {
  return e.kind === 'tool' ? e.result : undefined
}
</script>

<template>
  <div
    ref="rootEl"
    class="stream-log space-y-5"
    :class="{ 'stream-log--live': running, 'stream-log--motion': motion, 'stream-log--fold-instant': foldInstant }"
    v-on="motion ? { [UNFOLD_EVENT]: onUnfold } : {}"
  >
    <div class="sr-only" role="status" aria-live="polite" aria-atomic="true">{{ announcement }}</div>
    <!-- v-memo (in StreamLogChunk, deps from `entryMemo`): freeze a finalized
         entry so a streamed update to the LAST entry (or a tool result
         attaching, a toggle, a copy flash) never re-renders the whole history. -->
    <!-- `stream-log--live` opts the entries into `content-visibility: auto` so WebKit
         skips layout+paint while it is off-screen, keeping the reflow cost of
         each streamed chunk proportional to what's on screen. It takes effect
         only once `v-entry-size` has measured the entry (so the skipped entry
         reserves the height it really had) and only WHILE THE RUN IS LIVE.
         Reading a finished run is pure scrolling: content that stays laid out
         costs a paint to scroll past, whereas a skipped entry has to be laid
         out again from scratch in the frame it re-enters the viewport — so
         skipping is a loss there, and that stutter is what the reader feels.
         The last entry is excluded while streaming: it's always in view and
         its height changes every chunk, which makes the placeholder thrash.
         Both are decided in CSS (container class + `:nth-last-child`, see the
         style block), not per entry, so a turn starting, ending or appending
         an entry never invalidates every entry's memo. -->
    <!-- Chunked: each StreamLogChunk renders its own entries (with its own
         v-memo cache) and re-renders only when its entries or the state they
         read changed (see `chunks`); it adds no element, so the entries stay
         direct children of this log. Each entry's wrapper, its memo deps and
         attributes come from `entryMemo` / `entryAttrs`; the slot renders its
         content. The slot reads only its own props, never `chunk`, which keeps
         it a stable slot Vue doesn't force-update. -->
    <StreamLogChunk
      v-for="chunk in chunks"
      :key="chunk.key"
      :items="chunk.items"
      :start="chunk.start"
      :dividers="chunkDividers.get(chunk.key) ?? NO_DIVIDERS"
      :memo="entryMemo"
      :attrs="entryAttrs"
      :entry-size="vEntrySize"
    >
    <template #default="{ entry, dividers }">
      <!-- A finished run of tool steps folded into one line (with `motion`):
           the summary sits on the run's first step and opens the rows. -->
      <button
        v-if="motion && foldOf[keyOf(entry)]?.role === 'head'"
        type="button"
        class="step-group-head"
        :aria-expanded="!!groupOpen[keyOf(entry)]"
        :title="groupOpen[keyOf(entry)] ? t('streamLog.group.collapse') : t('streamLog.group.expand')"
        @click="toggleGroup(keyOf(entry))"
      >
        <ChevronRight class="step-group-chev" :class="{ 'rotate-90': groupOpen[keyOf(entry)] }" :stroke-width="2" />
        <span>{{ groupSummary(foldOf[keyOf(entry)]?.parts) }}</span>
      </button>
      <!-- Day divider, inside the entry so it shares its memo. Only chat
           entries get one (see `dividers`), so it never sits inside a
           timeline step. -->
      <div
        v-if="dividers.has(keyOf(entry))"
        class="mb-3 flex items-center gap-2 text-meta text-muted-foreground"
      >
        <span class="h-px flex-1 bg-border" />
        <time :title="fullTime(dividers.get(keyOf(entry))!)">{{ dividerLabel(dividers.get(keyOf(entry))!) }}</time>
        <span class="h-px flex-1 bg-border" />
      </div>
      <!-- System init banner -->
      <div
        v-if="entry.kind === 'system'"
        class="flex items-center gap-2 text-2xs font-mono text-subtle-foreground border-b border-border pb-2"
      >
        <Cpu class="h-3 w-3" :stroke-width="1.5" />
        <span>{{ t('streamLog.session') }}</span>
        <span v-if="entry.model" class="text-foreground/70">{{ entry.model }}</span>
        <span v-if="entry.tools?.length" class="text-subtle-foreground">· {{ t('streamLog.tools', { count: entry.tools.length }) }}</span>
      </div>

      <!-- User follow-up — right-aligned primary-tinted bubble; under it a foot
           row: hover actions, then the send time (full date on hover). -->
      <div v-else-if="entry.kind === 'user'" class="group/user flex flex-col items-end pl-10 my-1">
        <div
          class="user-bubble max-w-[82%] rounded-[18px] rounded-br-[6px] bg-primary/[.09] border border-primary/15 px-3.5 py-2 text-sm leading-relaxed text-foreground"
        >
          <div
            v-if="entry.ideContext?.length"
            class="mb-2 pb-2 border-b border-primary/15 flex flex-col items-end"
          >
            <IdeContextChip :items="entry.ideContext" variant="inside" @open-file="(p) => emit('open-file', p)" />
          </div>
          <div
            v-if="entry.images && entry.images.length"
            class="flex flex-wrap gap-1.5"
            :class="entry.text ? 'mb-2' : ''"
          >
            <img
              v-for="(img, ii) in entry.images"
              :key="ii"
              :src="imageSrc(img)"
              class="max-h-40 max-w-48 rounded-md border border-primary/20 object-contain"
              :alt="t('run.attachedImage')"
            />
          </div>
          <CollapsibleMessage v-if="entry.text" :max-height="256" fade="mask" :disabled="keyOf(entry) === lastUserKey">
            <div class="whitespace-pre-wrap"><template
                v-for="(seg, si) in userSegments(entry.text)"
                :key="si"
              ><span
                  v-if="seg.path"
                  class="font-medium text-primary cursor-pointer underline decoration-dotted underline-offset-2 hover:text-primary/75"
                  :title="t('streamLog.openFile', { path: seg.path })"
                  role="button"
                  @click="emit('open-file', seg.path!)"
                >{{ seg.text }}</span><template v-else>{{ seg.text }}</template></template></div>
          </CollapsibleMessage>
        </div>
        <div v-if="entry.text || entry.ts || canEditMessages" class="mt-0.5 flex items-center gap-1 pr-1">
          <Button
            v-if="entry.text"
            size="icon-xs"
            variant="ghost"
            class="stream-msg-action opacity-0 transition-opacity group-hover/user:opacity-100 focus-visible:opacity-100"
            :title="copiedCmd[keyOf(entry)] ? t('streamLog.copied') : t('streamLog.copyMessage')"
            :aria-label="t('streamLog.copyMessage')"
            @click="copyUserText(entry)"
          >
            <Check v-if="copiedCmd[keyOf(entry)]" class="h-3 w-3 text-success" :stroke-width="2" />
            <Copy v-else class="h-3 w-3" :stroke-width="1.75" />
          </Button>
          <Button
            v-if="canEditMessages"
            size="icon-xs"
            variant="ghost"
            class="stream-msg-action opacity-0 transition-opacity group-hover/user:opacity-100 focus-visible:opacity-100"
            :title="t('streamLog.editResend')"
            :aria-label="t('streamLog.editResend')"
            @click="emit('edit-message', entry.text, entry.images ?? [])"
          >
            <Pencil class="h-3 w-3" :stroke-width="1.75" />
          </Button>
          <time
            v-if="entry.ts"
            :datetime="new Date(entry.ts).toISOString()"
            :title="fullTime(entry.ts)"
            class="text-caption tabular-nums text-muted-foreground"
          >{{ clockTime(entry.ts) }}</time>
        </div>
      </div>

      <!-- IDE context — file the editor auto-attached to the turn (opened file
           or selection). A subtle chip, not a chat bubble: the user didn't type
           it. The filename opens the file in the viewer. -->
      <div v-else-if="entry.kind === 'ide-context'" class="flex justify-end pl-10 -my-0.5">
        <IdeContextChip :items="entry.items" variant="standalone" @open-file="(p) => emit('open-file', p)" />
      </div>

      <!-- Compaction summary — context was condensed; show a divider, expandable to read it -->
      <div v-else-if="entry.kind === 'compact'" class="my-3">
        <div class="flex items-center gap-2 text-subtle-foreground">
          <span class="h-px flex-1 bg-border" />
          <button
            class="inline-flex items-center gap-1.5 text-meta font-medium uppercase tracking-wide hover:text-foreground/70 transition-colors"
            :title="expandedCompacts.has(keyOf(entry)) ? t('streamLog.hideSummary') : t('streamLog.showSummary')"
            @click="toggleCompact(entry)"
          >
            <Archive class="h-3 w-3" :stroke-width="1.75" />
            {{ t('streamLog.contextCompacted') }}
            <ChevronRight class="h-3 w-3 transition-transform" :class="expandedCompacts.has(keyOf(entry)) ? 'rotate-90' : ''" :stroke-width="2" />
          </button>
          <span class="h-px flex-1 bg-border" />
        </div>
        <MotionCollapse :open="expandedCompacts.has(keyOf(entry))" :animate="motion">
          <div
            v-file-links
            v-mermaid
            v-copy-code
            v-html="renderText(entry.summary)"
            class="markdown-output mt-2 text-xs leading-relaxed text-foreground/70 bg-muted/40 border border-border rounded-lg px-3 py-2.5"
            @click="onProseClick"
          />
        </MotionCollapse>
      </div>

      <!-- Local slash command (e.g. /compact) the user ran — a slim marker, not a chat bubble -->
      <div v-else-if="entry.kind === 'command'" class="my-1.5 flex flex-col items-center gap-1">
        <div
          v-if="entry.name"
          class="inline-flex items-center gap-1.5 rounded-full bg-muted/60 border border-border px-2.5 py-1 text-meta"
        >
          <Terminal class="h-3 w-3 text-subtle-foreground" :stroke-width="1.75" />
          <span class="font-mono font-medium text-foreground/75">{{ entry.name }}</span>
          <span v-if="entry.args" class="font-mono text-subtle-foreground">{{ entry.args }}</span>
        </div>
        <div v-if="entry.stdout" class="text-meta font-mono text-subtle-foreground">{{ entry.stdout }}</div>
      </div>

      <!-- Harness-injected message (skill body, conductor nudge, task notification, meta) — a slim
           marker the user can expand; it isn't something they typed. -->
      <div v-else-if="entry.kind === 'injected'" class="my-1.5 flex flex-col items-start gap-1">
        <button
          class="inline-flex max-w-full items-center gap-1.5 rounded-full bg-muted/60 border border-border px-2.5 py-1 text-meta text-subtle-foreground hover:text-foreground/80 transition-colors"
          :title="expandedCompacts.has(keyOf(entry)) ? t('streamLog.hideInjected') : t('streamLog.showInjected')"
          @click="toggleCompact(entry)"
        >
          <BookOpen v-if="entry.source === 'skill'" class="h-3 w-3" :stroke-width="1.75" />
          <BellRing v-else-if="entry.source === 'session'" class="h-3 w-3" :stroke-width="1.75" />
          <SquareTerminal v-else-if="entry.source === 'task'" class="h-3 w-3 shrink-0" :stroke-width="1.75" />
          <Info v-else class="h-3 w-3" :stroke-width="1.75" />
          <span class="shrink-0">{{ t(`streamLog.injected.${entry.source}`) }}</span>
          <span v-if="entry.label" class="min-w-0 truncate font-medium text-foreground/75" :class="entry.source === 'task' ? '' : 'font-mono'">{{ entry.label }}</span>
          <ChevronRight class="h-3 w-3 transition-transform" :class="expandedCompacts.has(keyOf(entry)) ? 'rotate-90' : ''" :stroke-width="2" />
        </button>
        <MotionCollapse :open="expandedCompacts.has(keyOf(entry))" :animate="motion">
          <div
            v-file-links
            v-mermaid
            v-copy-code
            v-html="renderText(entry.text)"
            class="markdown-output w-full mt-1 text-xs leading-relaxed text-foreground/70 bg-muted/40 border border-border rounded-lg px-3 py-2.5"
            @click="onProseClick"
          />
        </MotionCollapse>
      </div>

      <!-- Assistant text — always rendered in full, never collapsed. StreamText
           reveals a streaming entry gradually and renders the markdown.
           Diagrams and copy buttons wait until the entry settles: its source
           is incomplete and its innerHTML is replaced on every reveal tick. -->
      <StreamText
        v-else-if="entry.kind === 'text'"
        v-slot="{ html, streaming }"
        :text="entry.text"
        :streaming="!!entry.streaming"
        :render-text="renderText"
        :slot-deps="fileMatcher"
        :fade="motion"
      >
        <div
          v-file-links="html"
          v-mermaid="!streaming"
          v-copy-code="!streaming"
          v-html="html"
          class="markdown-output text-sm leading-relaxed text-foreground"
          @click="onProseClick"
        />
      </StreamText>

      <!-- Thinking -->
      <!-- The Tahoe skin folds this to an icon on the rail and a one-line
           preview that opens on click (`thinking-*` classes in tahoe.css). -->
      <div
        v-else-if="entry.kind === 'thinking'"
        class="thinking-step text-xs italic text-subtle-foreground border-l-2 border-foreground/10 pl-3 py-1"
        :class="{ 'is-open': expanded[keyOf(entry)] }"
      >
        <div class="thinking-head flex items-center gap-1 mb-1 text-2xs uppercase tracking-wider not-italic">
          <Brain class="h-3 w-3" :stroke-width="1.5" />
          <span class="thinking-label">{{ t('streamLog.thinking') }}</span>
        </div>
        <div
          class="thinking-body whitespace-pre-wrap"
          @click="toggleThinking(entry, $event)"
        >{{ entry.text }}</div>
      </div>

      <!-- Bash-family tool call — terminal-style card: purpose headline, the real
           command in a copyable terminal block, then its output. -->
      <div
        v-else-if="entry.kind === 'tool' && isBash(entry.name)"
        class="log-card rounded-lg border border-l-[3px] bg-card/80 shadow-sm shadow-black/20 overflow-hidden"
        :class="entry.result?.is_error
          ? 'border-border border-l-destructive/70'
          : ['border-border', toolStyle(entry.name).barClass]"
      >
        <button
          class="w-full flex items-center gap-2 px-3 py-1.5 text-left hover:bg-foreground/[0.07] transition-colors cursor-pointer"
          @click="toggle(entry)"
        >
          <ChevronRight
            class="log-chev h-3 w-3 text-subtle-foreground transition-transform shrink-0"
            :stroke-width="1.75"
            :class="{ 'rotate-90': expanded[keyOf(entry)] }"
          />
          <Terminal class="h-3.5 w-3.5 shrink-0 text-emerald-600 dark:text-emerald-400" :stroke-width="1.75" />
          <!-- Primary line: the command's purpose (description), or the command
               itself when no description was provided. -->
          <span class="log-label text-xs text-foreground/80 truncate">{{ bashHeadline(entry.name, entry.input) }}</span>
          <span
            v-if="bashInfo(entry.input).background"
            class="text-2xs uppercase tracking-wider text-subtle-foreground border border-border rounded px-1 shrink-0"
          >bg</span>
          <span v-if="entry.result?.is_error" class="log-status ml-auto text-2xs text-destructive shrink-0 flex items-center gap-0.5">
            <XCircle class="h-3 w-3" :stroke-width="1.75" />{{ t('streamLog.error') }}
          </span>
          <span v-else-if="entry.result" class="log-status ml-auto text-2xs text-success/80 shrink-0 flex items-center gap-0.5">
            <CheckCircle2 class="h-3 w-3" :stroke-width="1.75" />
          </span>
          <span v-else class="log-status ml-auto text-2xs text-warning/80 shrink-0 flex items-center gap-1"><Loader2 class="stream-pending-spin h-3 w-3" :stroke-width="1.75" /><span class="log-status-text">{{ t('streamLog.running') }}</span></span>
        </button>
        <MotionCollapse :open="!!expanded[keyOf(entry)]" :animate="motion">
          <div class="border-t border-border">
            <!-- Real command executed on the machine — terminal look + copy.
                 Shell-management tools (BashOutput/KillShell) carry no command,
                 so skip the block entirely rather than render an empty `$`. -->
            <div v-if="bashInfo(entry.input).command" class="px-3 py-2 bg-zinc-950/90 dark:bg-black/40 relative group/cmd">
              <div class="text-2xs uppercase tracking-wider text-white/40 mb-1 flex items-center justify-between">
                <span>{{ t('streamLog.command') }}</span>
                <button
                  class="inline-flex items-center gap-1 text-white/60 hover:text-white cursor-pointer"
                  :title="copiedCmd[keyOf(entry)] ? t('streamLog.copied') : t('streamLog.copyCommand')"
                  @click.stop="copyCommand(entry, entry.input)"
                >
                  <component :is="copiedCmd[keyOf(entry)] ? Check : Copy" class="h-3 w-3" :stroke-width="1.75" />
                  <span class="text-2xs">{{ copiedCmd[keyOf(entry)] ? t('streamLog.copiedShort') : t('streamLog.copyShort') }}</span>
                </button>
              </div>
              <pre class="text-meta font-mono text-emerald-300/90 whitespace-pre-wrap break-words leading-relaxed max-h-60 overflow-auto"><span class="select-none text-emerald-500/60">$ </span>{{ outputText(entry, bashInfo(entry.input).command) }}</pre>
              <button
                v-if="outputClipped(entry, bashInfo(entry.input).command)"
                class="mt-1 text-2xs text-primary/80 hover:text-primary cursor-pointer"
                @click.stop="showFullOutput(entry)"
              >{{ t('streamLog.showAllOutput', { size: formatSize(bashInfo(entry.input).command.length) }) }}</button>
            </div>
            <!-- Command output (stdout/stderr). -->
            <div v-if="entry.result" class="px-3 py-2 border-t border-border">
              <div class="text-2xs uppercase tracking-wider text-subtle-foreground mb-1">
                {{ entry.result.is_error ? t('streamLog.error') : t('streamLog.output') }}
              </div>
              <pre
                v-if="entry.result.content"
                class="text-meta font-mono whitespace-pre-wrap break-words max-h-96 overflow-auto"
                :class="entry.result.is_error ? 'text-destructive' : 'text-foreground/70'"
              >{{ outputText(entry, entry.result.content) }}</pre>
              <div v-else class="text-meta font-mono text-subtle-foreground italic">{{ t('streamLog.noOutput') }}</div>
              <button
                v-if="outputClipped(entry, entry.result.content)"
                class="mt-1 text-2xs text-primary/80 hover:text-primary cursor-pointer"
                @click.stop="showFullOutput(entry)"
              >{{ t('streamLog.showAllOutput', { size: formatSize(entry.result.content.length) }) }}</button>
            </div>
          </div>
        </MotionCollapse>
      </div>

      <!-- File-editing tool call (Edit / MultiEdit / Write) — unified diff view. -->
      <div
        v-else-if="entry.kind === 'tool' && isEditTool(entry.name)"
        class="log-card rounded-lg border border-l-[3px] bg-card/80 shadow-sm shadow-black/20 overflow-hidden"
        :class="entry.result?.is_error
          ? 'border-border border-l-destructive/70'
          : ['border-border', toolStyle(entry.name).barClass]"
      >
        <button
          class="w-full flex items-center gap-2 px-3 py-1.5 text-left hover:bg-foreground/[0.07] transition-colors cursor-pointer"
          @click="toggle(entry)"
        >
          <ChevronRight
            class="log-chev h-3 w-3 text-subtle-foreground transition-transform shrink-0"
            :stroke-width="1.75"
            :class="{ 'rotate-90': expanded[keyOf(entry)] }"
          />
          <component
            :is="toolStyle(entry.name).icon"
            class="h-3.5 w-3.5 shrink-0"
            :class="toolStyle(entry.name).iconClass"
            :stroke-width="1.75"
          />
          <span class="log-label text-xs font-mono font-semibold shrink-0" :class="toolStyle(entry.name).nameClass">{{ entry.name }}</span>
          <span
            v-if="fileTarget(entry.input)"
            class="text-meta font-mono text-info/90 truncate underline decoration-dotted underline-offset-2 hover:text-info cursor-pointer"
            :title="t('streamLog.openFile', { path: fileTarget(entry.input) })"
            role="button"
            @click.stop="emit('open-file', fileTarget(entry.input)!)"
          >{{ fileTarget(entry.input) }}</span>
          <!-- One Codex patch can span several files; the rest are listed below. -->
          <span
            v-if="extraFileCount(entry.input)"
            class="text-2xs font-mono text-subtle-foreground shrink-0"
            :title="toolFileTargets(entry.input).join('\n')"
          >{{ t('streamLog.moreFiles', { count: extraFileCount(entry.input) }) }}</span>
          <!-- +added / −removed stat badge -->
          <span
            v-if="editStats(entry.name, entry.input).added || editStats(entry.name, entry.input).removed"
            class="text-2xs font-mono shrink-0 flex items-center gap-1"
          >
            <!-- With `motion`, a diff that streamed in live counts its lines up. -->
            <span v-if="editStats(entry.name, entry.input).added" class="text-success">+<CountUp
              v-if="motion"
              :value="editStats(entry.name, entry.input).added"
              :animate="liveTools.has(keyOf(entry))"
            /><template v-else>{{ editStats(entry.name, entry.input).added }}</template></span>
            <span v-if="editStats(entry.name, entry.input).removed" class="text-destructive">−<CountUp
              v-if="motion"
              :value="editStats(entry.name, entry.input).removed"
              :animate="liveTools.has(keyOf(entry))"
            /><template v-else>{{ editStats(entry.name, entry.input).removed }}</template></span>
          </span>
          <span v-if="entry.result?.is_error" class="log-status ml-auto text-2xs text-destructive shrink-0 flex items-center gap-0.5">
            <XCircle class="h-3 w-3" :stroke-width="1.75" />{{ t('streamLog.error') }}
          </span>
          <span v-else-if="entry.result" class="log-status ml-auto text-2xs text-success/80 shrink-0 flex items-center gap-0.5">
            <CheckCircle2 class="h-3 w-3" :stroke-width="1.75" />
          </span>
          <span v-else class="log-status ml-auto text-2xs text-warning/80 shrink-0 flex items-center gap-1"><Loader2 class="stream-pending-spin h-3 w-3" :stroke-width="1.75" /><span class="log-status-text">{{ t('streamLog.running') }}</span></span>
        </button>
        <MotionCollapse :open="!!expanded[keyOf(entry)]" :animate="motion">
          <div class="border-t border-border p-2 space-y-2">
            <template v-for="(part, pi) in editParts(entry.name, entry.input)" :key="pi">
              <!-- Per-file heading, shown once per file when a call spans several.
                   A single-file call already names it in the header. -->
              <div
                v-if="part.path && extraFileCount(entry.input) && part.path !== editParts(entry.name, entry.input)[pi - 1]?.path"
                class="px-1 pt-1 text-meta font-mono text-info/90 truncate underline decoration-dotted underline-offset-2 hover:text-info cursor-pointer"
                :title="t('streamLog.openFile', { path: part.path })"
                role="button"
                @click="emit('open-file', part.path!)"
              >{{ part.path }}</div>
              <!-- Staggers once, on its first mount while the run is live: never
                   again when the card is re-expanded. -->
              <DiffView
                :before="part.before"
                :after="part.after"
                :animate="motion && running && liveTools.has(keyOf(entry)) && !diffStaggered.has(keyOf(entry))"
                @vue:mounted="diffStaggered.add(keyOf(entry))"
              />
            </template>
            <div v-if="entry.result?.is_error" class="px-1">
              <div class="text-2xs uppercase tracking-wider text-subtle-foreground mb-1">{{ t('streamLog.error') }}</div>
              <pre class="text-meta font-mono text-destructive whitespace-pre-wrap break-words max-h-60 overflow-auto">{{ outputText(entry, entry.result.content) }}</pre>
              <button
                v-if="outputClipped(entry, entry.result.content)"
                class="mt-1 text-2xs text-primary/80 hover:text-primary cursor-pointer"
                @click.stop="showFullOutput(entry)"
              >{{ t('streamLog.showAllOutput', { size: formatSize(entry.result.content.length) }) }}</button>
            </div>
          </div>
        </MotionCollapse>
      </div>

      <!-- Sub-agent (Task): subagent + goal in header, its report rendered as markdown. -->
      <div
        v-else-if="entry.kind === 'tool' && isAgentTool(entry.name)"
        class="log-card rounded-lg border border-l-[3px] bg-card/80 shadow-sm shadow-black/20 overflow-hidden"
        :class="entry.result?.is_error ? 'border-border border-l-destructive/70' : ['border-border', toolStyle(entry.name).barClass]"
      >
        <button class="w-full flex items-center gap-2 px-3 py-1.5 text-left hover:bg-foreground/[0.07] transition-colors cursor-pointer" @click="toggle(entry)">
          <ChevronRight class="log-chev h-3 w-3 text-subtle-foreground transition-transform shrink-0" :stroke-width="1.75" :class="{ 'rotate-90': expanded[keyOf(entry)] }" />
          <Bot class="h-3.5 w-3.5 shrink-0 text-fuchsia-600 dark:text-fuchsia-400" :stroke-width="1.75" />
          <span class="log-label text-xs font-mono font-semibold shrink-0 text-fuchsia-700 dark:text-fuchsia-300">{{ agentInfo(entry.input).subagent || t('streamLog.agent') }}</span>
          <span class="text-meta text-subtle-foreground truncate">{{ agentInfo(entry.input).description }}</span>
          <span v-if="entry.result?.is_error" class="log-status ml-auto text-2xs text-destructive shrink-0 flex items-center gap-0.5"><XCircle class="h-3 w-3" :stroke-width="1.75" />{{ t('streamLog.error') }}</span>
          <span v-else-if="entry.result" class="log-status ml-auto text-2xs text-success/80 shrink-0 flex items-center gap-0.5"><CheckCircle2 class="h-3 w-3" :stroke-width="1.75" /></span>
          <span v-else class="log-status ml-auto text-2xs text-warning/80 shrink-0 flex items-center gap-1"><Loader2 class="stream-pending-spin h-3 w-3" :stroke-width="1.75" /><span class="log-status-text">{{ t('streamLog.running') }}</span></span>
        </button>
        <MotionCollapse :open="!!expanded[keyOf(entry)]" :animate="motion">
          <div class="border-t border-border">
            <div v-if="agentInfo(entry.input).prompt" class="px-3 py-2 bg-black/20 dark:bg-black/25">
              <div class="text-2xs uppercase tracking-wider text-subtle-foreground mb-1">{{ t('streamLog.task') }}</div>
              <pre class="text-meta font-mono text-foreground/70 whitespace-pre-wrap break-words max-h-60 overflow-auto">{{ agentInfo(entry.input).prompt }}</pre>
            </div>
            <div v-if="entry.result" class="px-3 py-2 border-t border-border">
              <div class="text-2xs uppercase tracking-wider text-subtle-foreground mb-1">{{ entry.result.is_error ? t('streamLog.error') : t('streamLog.result') }}</div>
              <div
                v-if="!entry.result.is_error"
                v-file-links v-mermaid v-copy-code
                v-html="renderText(entry.result.content)"
                class="markdown-output text-sm leading-relaxed text-foreground"
                @click="onProseClick"
              />
              <pre v-else class="text-meta font-mono text-destructive whitespace-pre-wrap break-words max-h-96 overflow-auto">{{ outputText(entry, entry.result.content) }}</pre>
              <button
                v-if="outputClipped(entry, entry.result.content)"
                class="mt-1 text-2xs text-primary/80 hover:text-primary cursor-pointer"
                @click.stop="showFullOutput(entry)"
              >{{ t('streamLog.showAllOutput', { size: formatSize(entry.result.content.length) }) }}</button>
            </div>
          </div>
        </MotionCollapse>
      </div>

      <!-- AskUserQuestion: questions + options, and the user's answer. -->
      <div
        v-else-if="entry.kind === 'tool' && isAskUserTool(entry.name)"
        class="log-card rounded-lg border border-l-[3px] bg-card/80 shadow-sm shadow-black/20 overflow-hidden"
        :class="entry.result?.is_error ? 'border-border border-l-destructive/70' : ['border-border', toolStyle(entry.name).barClass]"
      >
        <button class="w-full flex items-center gap-2 px-3 py-1.5 text-left hover:bg-foreground/[0.07] transition-colors cursor-pointer" @click="toggle(entry)">
          <ChevronRight class="log-chev h-3 w-3 text-subtle-foreground transition-transform shrink-0" :stroke-width="1.75" :class="{ 'rotate-90': expanded[keyOf(entry)] }" />
          <MessageCircleQuestion class="h-3.5 w-3.5 shrink-0 text-blue-600 dark:text-blue-400" :stroke-width="1.75" />
          <span class="log-label text-xs font-mono font-semibold shrink-0 text-blue-700 dark:text-blue-300">{{ t('streamLog.question') }}</span>
          <span class="text-meta text-subtle-foreground truncate">{{ askQuestions(entry.input)[0]?.question }}</span>
          <span v-if="entry.result" class="log-status ml-auto text-2xs text-success/80 shrink-0 flex items-center gap-0.5"><CheckCircle2 class="h-3 w-3" :stroke-width="1.75" /></span>
          <span v-else class="log-status ml-auto text-2xs text-warning/80 shrink-0 flex items-center gap-1"><Loader2 class="stream-pending-spin h-3 w-3" :stroke-width="1.75" /><span class="log-status-text">{{ t('streamLog.waiting') }}</span></span>
        </button>
        <MotionCollapse :open="!!expanded[keyOf(entry)]" :animate="motion">
          <div class="border-t border-border px-3 py-2 space-y-3">
            <div v-for="(q, qi) in askQuestions(entry.input)" :key="qi" class="space-y-1.5">
              <div class="text-xs font-medium text-foreground/85">{{ q.question }}</div>
              <div v-for="(opt, oi) in q.options" :key="oi" class="flex gap-2 text-meta pl-2">
                <Circle class="h-3 w-3 mt-0.5 shrink-0 text-subtle-foreground" :stroke-width="1.75" />
                <div><span class="font-medium text-foreground/80">{{ opt.label }}</span><span v-if="opt.description" class="text-subtle-foreground"> — {{ opt.description }}</span></div>
              </div>
            </div>
            <div v-if="entry.result" class="pt-1 border-t border-border">
              <div class="text-2xs uppercase tracking-wider text-subtle-foreground mb-1 mt-2">{{ t('streamLog.answer') }}</div>
              <pre class="text-meta font-mono text-success whitespace-pre-wrap break-words max-h-96 overflow-auto">{{ outputText(entry, entry.result.content) }}</pre>
              <button
                v-if="outputClipped(entry, entry.result.content)"
                class="mt-1 text-2xs text-primary/80 hover:text-primary cursor-pointer"
                @click.stop="showFullOutput(entry)"
              >{{ t('streamLog.showAllOutput', { size: formatSize(entry.result.content.length) }) }}</button>
            </div>
          </div>
        </MotionCollapse>
      </div>

      <!-- TodoWrite: render the plan as a status checklist. -->
      <div
        v-else-if="entry.kind === 'tool' && isTodoTool(entry.name)"
        class="log-card rounded-lg border border-l-[3px] bg-card/80 shadow-sm shadow-black/20 overflow-hidden"
        :class="['border-border', toolStyle(entry.name).barClass]"
      >
        <button class="w-full flex items-center gap-2 px-3 py-1.5 text-left hover:bg-foreground/[0.07] transition-colors cursor-pointer" @click="toggle(entry)">
          <ChevronRight class="log-chev h-3 w-3 text-subtle-foreground transition-transform shrink-0" :stroke-width="1.75" :class="{ 'rotate-90': expanded[keyOf(entry)] }" />
          <ListTodo class="h-3.5 w-3.5 shrink-0 text-blue-600 dark:text-blue-400" :stroke-width="1.75" />
          <span class="log-label text-xs font-mono font-semibold shrink-0 text-blue-700 dark:text-blue-300">{{ t('streamLog.todos') }}</span>
          <span class="text-meta text-subtle-foreground tabular-nums shrink-0">{{ todoStats(entry.input).done }}/{{ todoStats(entry.input).total }}</span>
          <span class="text-meta text-subtle-foreground truncate">{{ todoItems(entry.input).find((t) => t.status === 'in_progress')?.content }}</span>
        </button>
        <MotionCollapse :open="!!expanded[keyOf(entry)]" :animate="motion">
          <div class="border-t border-border px-3 py-2 space-y-1">
            <div v-for="(t, ti) in todoItems(entry.input)" :key="ti" class="flex items-start gap-2 text-xs">
              <CheckCircle2 v-if="t.status === 'completed'" class="h-3.5 w-3.5 mt-0.5 shrink-0 text-success" :stroke-width="1.75" />
              <CircleDot v-else-if="t.status === 'in_progress'" class="h-3.5 w-3.5 mt-0.5 shrink-0 text-warning" :stroke-width="1.75" />
              <Circle v-else class="h-3.5 w-3.5 mt-0.5 shrink-0 text-subtle-foreground" :stroke-width="1.75" />
              <span :class="{
                'line-through text-subtle-foreground': t.status === 'completed',
                'text-foreground/85 font-medium': t.status === 'in_progress',
                'text-foreground/70': t.status === 'pending',
              }">{{ t.content }}</span>
            </div>
          </div>
        </MotionCollapse>
      </div>

      <!-- ToolSearch: the search query + matched tools. -->
      <div
        v-else-if="entry.kind === 'tool' && isToolSearchTool(entry.name)"
        class="log-card rounded-lg border border-l-[3px] bg-card/80 shadow-sm shadow-black/20 overflow-hidden"
        :class="entry.result?.is_error ? 'border-border border-l-destructive/70' : ['border-border', toolStyle(entry.name).barClass]"
      >
        <button class="w-full flex items-center gap-2 px-3 py-1.5 text-left hover:bg-foreground/[0.07] transition-colors cursor-pointer" @click="toggle(entry)">
          <ChevronRight class="log-chev h-3 w-3 text-subtle-foreground transition-transform shrink-0" :stroke-width="1.75" :class="{ 'rotate-90': expanded[keyOf(entry)] }" />
          <Search class="h-3.5 w-3.5 shrink-0 text-teal-600 dark:text-teal-400" :stroke-width="1.75" />
          <span class="log-label text-xs font-mono font-semibold shrink-0 text-teal-700 dark:text-teal-300">{{ t('streamLog.toolSearch') }}</span>
          <span class="text-meta font-mono text-subtle-foreground truncate">{{ toolSearchQuery(entry.input) }}</span>
          <span v-if="entry.result?.is_error" class="log-status ml-auto text-2xs text-destructive shrink-0 flex items-center gap-0.5"><XCircle class="h-3 w-3" :stroke-width="1.75" />{{ t('streamLog.error') }}</span>
          <span v-else-if="entry.result" class="log-status ml-auto text-2xs text-success/80 shrink-0 flex items-center gap-0.5"><CheckCircle2 class="h-3 w-3" :stroke-width="1.75" /></span>
          <span v-else class="log-status ml-auto text-2xs text-warning/80 shrink-0 flex items-center gap-1"><Loader2 class="stream-pending-spin h-3 w-3" :stroke-width="1.75" /><span class="log-status-text">{{ t('streamLog.searching') }}</span></span>
        </button>
        <MotionCollapse :open="!!expanded[keyOf(entry)]" :animate="motion">
          <div class="border-t border-border">
            <div v-if="entry.result" class="px-3 py-2">
              <div class="text-2xs uppercase tracking-wider text-subtle-foreground mb-1">{{ entry.result.is_error ? t('streamLog.error') : t('streamLog.matches') }}</div>
              <pre class="text-meta font-mono whitespace-pre-wrap break-words max-h-96 overflow-auto" :class="entry.result.is_error ? 'text-destructive' : 'text-foreground/70'">{{ outputText(entry, entry.result.content) }}</pre>
              <button
                v-if="outputClipped(entry, entry.result.content)"
                class="mt-1 text-2xs text-primary/80 hover:text-primary cursor-pointer"
                @click.stop="showFullOutput(entry)"
              >{{ t('streamLog.showAllOutput', { size: formatSize(entry.result.content.length) }) }}</button>
            </div>
          </div>
        </MotionCollapse>
      </div>

      <!-- WebFetch / WebSearch: fetched content rendered as markdown. -->
      <div
        v-else-if="entry.kind === 'tool' && isWebTool(entry.name)"
        class="log-card rounded-lg border border-l-[3px] bg-card/80 shadow-sm shadow-black/20 overflow-hidden"
        :class="entry.result?.is_error ? 'border-border border-l-destructive/70' : ['border-border', toolStyle(entry.name).barClass]"
      >
        <button class="w-full flex items-center gap-2 px-3 py-1.5 text-left hover:bg-foreground/[0.07] transition-colors cursor-pointer" @click="toggle(entry)">
          <ChevronRight class="log-chev h-3 w-3 text-subtle-foreground transition-transform shrink-0" :stroke-width="1.75" :class="{ 'rotate-90': expanded[keyOf(entry)] }" />
          <Globe class="h-3.5 w-3.5 shrink-0 text-cyan-600 dark:text-cyan-400" :stroke-width="1.75" />
          <span class="log-label text-xs font-mono font-semibold shrink-0 text-cyan-700 dark:text-cyan-300">{{ entry.name.toLowerCase() === 'websearch' ? t('streamLog.webSearch') : t('streamLog.webFetch') }}</span>
          <span class="text-meta font-mono text-subtle-foreground truncate">{{ previewInput(entry.input) }}</span>
          <span v-if="entry.result?.is_error" class="log-status ml-auto text-2xs text-destructive shrink-0 flex items-center gap-0.5"><XCircle class="h-3 w-3" :stroke-width="1.75" />{{ t('streamLog.error') }}</span>
          <span v-else-if="entry.result" class="log-status ml-auto text-2xs text-success/80 shrink-0 flex items-center gap-0.5"><CheckCircle2 class="h-3 w-3" :stroke-width="1.75" /></span>
          <span v-else class="log-status ml-auto text-2xs text-warning/80 shrink-0 flex items-center gap-1"><Loader2 class="stream-pending-spin h-3 w-3" :stroke-width="1.75" /><span class="log-status-text">{{ t('streamLog.loading') }}</span></span>
        </button>
        <MotionCollapse :open="!!expanded[keyOf(entry)] && !!entry.result" :animate="motion">
          <div v-if="entry.result" class="border-t border-border px-3 py-2">
            <div
              v-if="!entry.result.is_error"
              v-file-links v-mermaid v-copy-code
              v-html="renderText(entry.result.content)"
              class="markdown-output text-sm leading-relaxed text-foreground max-h-[32rem] overflow-auto"
              @click="onProseClick"
            />
            <pre v-else class="text-meta font-mono text-destructive whitespace-pre-wrap break-words max-h-96 overflow-auto">{{ outputText(entry, entry.result.content) }}</pre>
            <button
              v-if="outputClipped(entry, entry.result.content)"
              class="mt-1 text-2xs text-primary/80 hover:text-primary cursor-pointer"
              @click.stop="showFullOutput(entry)"
            >{{ t('streamLog.showAllOutput', { size: formatSize(entry.result.content.length) }) }}</button>
          </div>
        </MotionCollapse>
      </div>

      <!-- ExitPlanMode: Claude's proposed plan, rendered as markdown. -->
      <div
        v-else-if="entry.kind === 'tool' && isPlanTool(entry.name)"
        class="log-card rounded-lg border border-l-[3px] bg-card/80 shadow-sm shadow-black/20 overflow-hidden"
        :class="['border-border', toolStyle(entry.name).barClass]"
      >
        <button class="w-full flex items-center gap-2 px-3 py-1.5 text-left hover:bg-foreground/[0.07] transition-colors cursor-pointer" @click="toggle(entry)">
          <ChevronRight class="log-chev h-3 w-3 text-subtle-foreground transition-transform shrink-0" :stroke-width="1.75" :class="{ 'rotate-90': expanded[keyOf(entry)] }" />
          <ClipboardList class="h-3.5 w-3.5 shrink-0 text-indigo-600 dark:text-indigo-400" :stroke-width="1.75" />
          <span class="log-label text-xs font-mono font-semibold shrink-0 text-indigo-700 dark:text-indigo-300">{{ t('streamLog.plan') }}</span>
          <span class="text-meta text-subtle-foreground truncate">{{ t('streamLog.proposedPlan') }}</span>
        </button>
        <MotionCollapse :open="!!expanded[keyOf(entry)]" :animate="motion">
          <div class="border-t border-border px-3 py-2">
            <div
              v-file-links v-mermaid v-copy-code
              v-html="renderText(planContent(entry.input))"
              class="markdown-output text-sm leading-relaxed text-foreground"
              @click="onProseClick"
            />
          </div>
        </MotionCollapse>
      </div>

      <!-- MCP tool / elicitation: server + action are surfaced up front. -->
      <div
        v-else-if="entry.kind === 'tool' && isMcpTool(entry.name)"
        class="log-card rounded-lg border border-l-[3px] bg-card/80 shadow-sm shadow-black/20 overflow-hidden"
        :class="entry.result?.is_error ? 'border-border border-l-destructive/70' : ['border-border', toolStyle(entry.name).barClass]"
      >
        <button class="w-full flex items-center gap-2 px-3 py-1.5 text-left hover:bg-foreground/[0.07] transition-colors cursor-pointer" @click="toggle(entry)">
          <ChevronRight class="log-chev h-3 w-3 text-subtle-foreground transition-transform shrink-0" :stroke-width="1.75" :class="{ 'rotate-90': expanded[keyOf(entry)] }" />
          <Server class="h-3.5 w-3.5 shrink-0 text-teal-600 dark:text-teal-400" :stroke-width="1.75" />
          <span class="log-label text-xs font-mono font-semibold shrink-0 text-teal-700 dark:text-teal-300">{{ t('streamLog.mcp') }}</span>
          <span class="text-2xs font-mono shrink-0 rounded border border-border bg-foreground/4 px-1.5 py-0.5 text-subtle-foreground truncate max-w-[10rem]" :title="mcpServerLabel(entry)">
            {{ mcpServerLabel(entry) }}
          </span>
          <span class="text-xs text-foreground/80 truncate">{{ mcpActionLabel(entry) }}</span>
          <span v-if="mcpSummary(entry)" class="text-meta text-subtle-foreground truncate">{{ mcpSummary(entry) }}</span>
          <span v-if="entry.result?.is_error" class="log-status ml-auto text-2xs text-destructive shrink-0 flex items-center gap-0.5"><XCircle class="h-3 w-3" :stroke-width="1.75" />denied</span>
          <span v-else-if="entry.result" class="log-status ml-auto text-2xs text-success/80 shrink-0 flex items-center gap-0.5"><CheckCircle2 class="h-3 w-3" :stroke-width="1.75" /></span>
          <span v-else class="log-status ml-auto text-2xs text-warning/80 shrink-0 flex items-center gap-1"><Loader2 class="stream-pending-spin h-3 w-3" :stroke-width="1.75" /><span class="log-status-text">waiting…</span></span>
        </button>
        <MotionCollapse :open="!!expanded[keyOf(entry)]" :animate="motion">
          <div class="border-t border-border">
            <div class="grid grid-cols-[6rem_minmax(0,1fr)] gap-x-3 gap-y-1 px-3 py-2 bg-black/20 dark:bg-black/25 text-meta">
              <div class="uppercase tracking-wider text-subtle-foreground">server</div>
              <div class="font-mono text-foreground/75 truncate">{{ mcpServerLabel(entry) }}</div>
              <div class="uppercase tracking-wider text-subtle-foreground">action</div>
              <div class="font-mono text-foreground/75 truncate">{{ mcpActionLabel(entry) }}</div>
              <template v-if="mcpSummary(entry)">
                <div class="uppercase tracking-wider text-subtle-foreground">message</div>
                <div class="text-foreground/70 whitespace-pre-wrap break-words">{{ mcpSummary(entry) }}</div>
              </template>
            </div>
            <div class="px-3 py-2 border-t border-border">
              <div class="text-2xs uppercase tracking-wider text-subtle-foreground mb-1">input</div>
              <pre class="text-meta font-mono text-foreground/70 whitespace-pre-wrap break-words max-h-60 overflow-auto">{{ outputText(entry, prettyInput(entry.input)) }}</pre>
              <button
                v-if="outputClipped(entry, prettyInput(entry.input))"
                class="mt-1 text-2xs text-primary/80 hover:text-primary cursor-pointer"
                @click.stop="showFullOutput(entry)"
              >{{ t('streamLog.showAllOutput', { size: formatSize(prettyInput(entry.input).length) }) }}</button>
            </div>
            <div v-if="entry.result" class="px-3 py-2 border-t border-border">
              <div class="text-2xs uppercase tracking-wider text-subtle-foreground mb-1">{{ entry.result.is_error ? 'status' : 'output' }}</div>
              <pre
                class="text-meta font-mono whitespace-pre-wrap break-words max-h-96 overflow-auto"
                :class="entry.result.is_error ? 'text-destructive' : 'text-foreground/70'"
              >{{ outputText(entry, entry.result.content) }}</pre>
              <button
                v-if="outputClipped(entry, entry.result.content)"
                class="mt-1 text-2xs text-primary/80 hover:text-primary cursor-pointer"
                @click.stop="showFullOutput(entry)"
              >{{ t('streamLog.showAllOutput', { size: formatSize(entry.result.content.length) }) }}</button>
            </div>
          </div>
        </MotionCollapse>
      </div>

      <!-- Tool call -->
      <div
        v-else-if="entry.kind === 'tool'"
        class="log-card rounded-lg border border-l-[3px] bg-card/80 shadow-sm shadow-black/20 overflow-hidden"
        :class="entry.result?.is_error
          ? 'border-border border-l-destructive/70'
          : ['border-border', toolStyle(entry.name).barClass]"
      >
        <button
          class="w-full flex items-center gap-2 px-3 py-1.5 text-left hover:bg-foreground/[0.07] transition-colors cursor-pointer"
          @click="toggle(entry)"
        >
          <ChevronRight
            class="log-chev h-3 w-3 text-subtle-foreground transition-transform shrink-0"
            :stroke-width="1.75"
            :class="{ 'rotate-90': expanded[keyOf(entry)] }"
          />
          <component
            :is="toolStyle(entry.name).icon"
            class="h-3.5 w-3.5 shrink-0"
            :class="toolStyle(entry.name).iconClass"
            :stroke-width="1.75"
          />
          <span class="log-label text-xs font-mono font-semibold shrink-0" :class="toolStyle(entry.name).nameClass">{{ entry.name }}</span>
          <!-- File-based tool: the path is clickable to preview the file. -->
          <span
            v-if="fileTarget(entry.input)"
            class="text-meta font-mono text-info/90 truncate underline decoration-dotted underline-offset-2 hover:text-info cursor-pointer"
            :title="'Open ' + fileTarget(entry.input)"
            role="button"
            @click.stop="emit('open-file', fileTarget(entry.input)!)"
          >{{ fileTarget(entry.input) }}</span>
          <span v-else class="text-meta font-mono text-subtle-foreground truncate">{{ previewInput(entry.input) }}</span>
          <span v-if="entry.result?.is_error" class="log-status ml-auto text-2xs text-destructive shrink-0 flex items-center gap-0.5">
            <XCircle class="h-3 w-3" :stroke-width="1.75" />error
          </span>
          <span v-else-if="entry.result" class="log-status ml-auto text-2xs text-success/80 shrink-0 flex items-center gap-0.5">
            <CheckCircle2 class="h-3 w-3" :stroke-width="1.75" />
          </span>
          <span v-else class="log-status ml-auto text-2xs text-warning/80 shrink-0 flex items-center gap-1"><Loader2 class="stream-pending-spin h-3 w-3" :stroke-width="1.75" /><span class="log-status-text">running…</span></span>
        </button>
        <MotionCollapse :open="!!expanded[keyOf(entry)]" :animate="motion">
          <div class="border-t border-border">
            <div class="px-3 py-2 bg-black/20 dark:bg-black/25">
              <div class="text-2xs uppercase tracking-wider text-subtle-foreground mb-1">input</div>
              <pre class="text-meta font-mono text-foreground/70 whitespace-pre-wrap break-words max-h-60 overflow-auto">{{ outputText(entry, prettyInput(entry.input)) }}</pre>
              <button
                v-if="outputClipped(entry, prettyInput(entry.input))"
                class="mt-1 text-2xs text-primary/80 hover:text-primary cursor-pointer"
                @click.stop="showFullOutput(entry)"
              >{{ t('streamLog.showAllOutput', { size: formatSize(prettyInput(entry.input).length) }) }}</button>
            </div>
            <div v-if="entry.result" class="px-3 py-2 border-t border-border">
              <div class="text-2xs uppercase tracking-wider text-subtle-foreground mb-1">
                {{ entry.result.is_error ? 'error' : 'output' }}
              </div>
              <pre
                class="text-meta font-mono whitespace-pre-wrap break-words max-h-96 overflow-auto"
                :class="entry.result.is_error ? 'text-destructive' : 'text-foreground/70'"
              >{{ outputText(entry, entry.result.content) }}</pre>
              <button
                v-if="outputClipped(entry, entry.result.content)"
                class="mt-1 text-2xs text-primary/80 hover:text-primary cursor-pointer"
                @click.stop="showFullOutput(entry)"
              >{{ t('streamLog.showAllOutput', { size: formatSize(entry.result.content.length) }) }}</button>
            </div>
          </div>
        </MotionCollapse>
      </div>

      <!-- Turn end. A failed turn (or one whose result carries its own text)
           gets a summary box — a successful turn's final message is already its
           own entry, so an empty "Completed" box would just be noise. Every
           successful turn ends on a muted meta line: model · finish time ·
           duration; a failed one keeps those in its box header. -->
      <div v-else-if="entry.kind === 'result'">
        <div
          v-if="entry.is_error || entry.text"
          class="mt-2 rounded-md border p-3"
          :class="entry.is_error
            ? 'border-destructive/30 bg-destructive/5'
            : 'border-success/20 bg-success/5'"
        >
          <div v-if="entry.is_error" class="flex items-center gap-2 mb-2">
            <component :is="XCircle" class="h-4 w-4 text-destructive" :stroke-width="2" />
            <span class="text-xs font-medium text-destructive">Failed</span>
            <div class="ml-auto flex items-center gap-3 text-2xs font-mono text-subtle-foreground">
              <span v-if="entry.model" :title="entry.model">{{ shortModelId(entry.model) }}</span>
              <time v-if="entry.ts" :title="fullTime(entry.ts)">{{ clockTime(entry.ts) }}</time>
              <span v-if="entry.duration_ms">{{ formatDuration(entry.duration_ms) }}</span>
              <span v-if="entry.num_turns">{{ entry.num_turns }} turns</span>
              <span v-if="entry.total_tokens">{{ formatTokens(entry.total_tokens) }} tok</span>
              <span v-if="entry.cost_usd" :title="entry.cost_estimated ? 'Estimated (subscription run)' : undefined">{{ entry.cost_estimated ? '~' : '' }}${{ entry.cost_usd.toFixed(4) }}</span>
            </div>
          </div>
          <div
            v-if="entry.text"
            v-file-links
            v-mermaid
            v-copy-code
            v-html="renderText(entry.text)"
            class="markdown-output text-sm leading-relaxed text-foreground"
            @click="onProseClick"
          />
        </div>
        <!-- A pill of its own (not a bare text line) so the turn's end — and
             when it happened — stands apart from the reply above it. -->
        <div
          v-if="!entry.is_error && (entry.model || entry.ts || entry.duration_ms)"
          class="turn-meta mb-1 inline-flex max-w-full items-center gap-1.5 rounded-full border border-border/70 bg-muted/50 px-2 py-0.5 text-caption tabular-nums text-muted-foreground"
          :class="entry.text ? 'mt-2' : 'mt-1'"
        >
          <template v-if="entry.ts">
            <Clock class="h-3 w-3 shrink-0" :stroke-width="1.75" />
            <time
              class="font-medium text-foreground/80"
              :datetime="new Date(entry.ts).toISOString()"
              :title="fullTime(entry.ts)"
            >{{ clockTime(entry.ts) }}</time>
          </template>
          <span v-if="entry.ts && entry.model" aria-hidden="true">·</span>
          <span v-if="entry.model" class="truncate" :title="entry.model">{{ shortModelId(entry.model) }}</span>
          <span v-if="(entry.ts || entry.model) && turnDuration(entry.duration_ms)" aria-hidden="true">·</span>
          <span v-if="turnDuration(entry.duration_ms)" class="shrink-0">{{ turnDuration(entry.duration_ms) }}</span>
        </div>
      </div>

      <!-- diagnostic log line (codex tracing / sidecar notes) -->
      <div
        v-else-if="entry.kind === 'log'"
        class="flex items-start gap-2 text-meta font-mono text-subtle-foreground leading-relaxed"
      >
        <Info class="h-3 w-3 mt-0.75 shrink-0 opacity-50" :stroke-width="1.75" />
        <span
          class="shrink-0 uppercase text-2xs font-semibold tracking-wide px-1 py-px rounded mt-px"
          :class="logBadgeClass(entry.level)"
        >{{ entry.level }}</span>
        <span class="whitespace-pre-wrap break-all">{{ entry.text }}</span>
      </div>

      <!-- stderr line -->
      <div
        v-else-if="entry.kind === 'error'"
        class="flex items-start gap-2 text-xs font-mono text-warning"
      >
        <AlertTriangle class="h-3 w-3 mt-0.5 shrink-0" :stroke-width="1.75" />
        <span class="whitespace-pre-wrap">{{ entry.text }}</span>
      </div>
    </template>
    </StreamLogChunk>

    <!-- Running indicator. With `motion`, a live status line: what the agent
         is doing, for how long, the context size. -->
    <StreamStatusLine
      v-if="liveStatus && !lastEntryIsResult"
      :kind="liveStatus.kind"
      :target="liveStatus.target"
      :since="liveStatus.since"
      :tokens="statusTokens"
    />
    <div
      v-else-if="running && !lastEntryIsResult"
      class="thinking-indicator flex items-center gap-2 text-xs font-mono"
    >
      <span class="inline-flex">
        <Sparkles class="h-3 w-3 text-emerald-600 dark:text-emerald-400" :stroke-width="1.75" />
      </span>
      <span class="thinking-text">thinking…</span>
    </div>
  </div>
</template>

<style>
/* Chat turns get 20px of air (`space-y-5`); a run of tool / thinking steps
   stays a tight 12px thread (the Tahoe skin turns this gap into padding). */
.stream-log > [data-step]:has(+ [data-step]) {
  margin-block-end: 0.75rem;
}
/* `content-visibility: auto` for StreamLog entries while the run is live, on
   every entry but the last — see the template. Replaces the per-entry
   `.stream-entry` class (base.css) so it needs no per-entry render state. An
   entry only opts in once its real height has been MEASURED (`data-measured`,
   `--stream-entry-h` from the size observer), so the placeholder it leaves is
   the size it really had and scrollHeight never jumps. Unscoped: Vue's scoped
   rewrite doesn't handle the `of S` selector argument. A step folded into its
   group's summary (`data-fold="closed"`, motion) is 0 tall: it must not keep
   reserving the height it was measured at. */
.stream-log--live > [data-entry][data-measured]:not([data-fold='closed']):nth-last-child(n + 2 of [data-entry]) {
  content-visibility: auto;
  contain-intrinsic-size: auto var(--stream-entry-h);
}
/* Pending tool rows: the label is static; a small spinner turns only while the
   run is live, so a row left unfinished by a cancelled run doesn't spin forever
   in the history. Unscoped so it reaches the Loader2 component's root. */
.stream-pending-spin {
  display: none;
}
.stream-log--live .stream-pending-spin {
  display: inline-block;
  animation: stream-pending-spin 1s linear infinite;
}
@keyframes stream-pending-spin {
  to { transform: rotate(360deg); }
}
@media (prefers-reduced-motion: reduce) {
  .stream-log--live .stream-pending-spin {
    animation: none;
  }
}
</style>

<style scoped>
/* Calm by design (the app stays open all day): without `motion` (the phone
   layout under reduced motion) icon and word are static. With it, the status line's label shimmers
   — but only while the run is live AND the window is focused and visible
   (chat-motion.css, lib/windowActivity), so an idle window does no per-frame
   work. */
.thinking-text {
  color: rgba(148, 163, 184, 0.8);
}
</style>
