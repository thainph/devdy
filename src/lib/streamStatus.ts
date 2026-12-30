// The live status line under a running turn (StreamLog): what the agent is
// doing right now, derived from the last entry of the log — thinking, reading
// a file, running a command, waiting for the user, writing the answer…
//
// Tests: src/lib/__tests__/streamStatus.test.mjs
import { toolFileTargets } from './toolFiles.ts'
import { toolCategory } from './toolSummary.ts'

export type StreamStatusKind =
  | 'thinking'
  | 'reading'
  | 'editing'
  | 'writing'
  | 'running'
  | 'searching'
  | 'webSearch'
  | 'fetching'
  | 'agent'
  | 'tool'
  | 'permission'
  | 'question'
  | 'answering'

export interface StreamStatus {
  kind: StreamStatusKind
  /** What it acts on (a file name, a command…), when the kind takes one. */
  target?: string
}

/** The fields of the last stream entry this module reads. */
export interface StatusEntry {
  kind: string
  name?: string
  input?: unknown
  result?: unknown
  streaming?: boolean
}

const TARGET_MAX = 48

function clip(s: string): string {
  const one = s.replace(/\s+/g, ' ').trim()
  return one.length > TARGET_MAX ? one.slice(0, TARGET_MAX - 1) + '…' : one
}

function baseName(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean)
  return parts[parts.length - 1] ?? path
}

function str(o: unknown, key: string): string {
  if (!o || typeof o !== 'object') return ''
  const v = (o as Record<string, unknown>)[key]
  return typeof v === 'string' ? v : ''
}

function hostOf(url: string): string {
  try {
    return new URL(url).host || url
  } catch {
    return url
  }
}

function toolStatus(name: string, input: unknown): StreamStatus {
  const n = (name || '').toLowerCase()
  if (n === 'askuserquestion') return { kind: 'question' }
  const file = toolFileTargets(input)[0]
  switch (toolCategory(name)) {
    case 'read':
      return file ? { kind: 'reading', target: baseName(file) } : { kind: 'tool', target: name }
    case 'edit':
      if (!file) return { kind: 'tool', target: name }
      return { kind: n === 'write' ? 'writing' : 'editing', target: baseName(file) }
    case 'run': {
      const cmd = str(input, 'command') || str(input, 'cmd')
      return cmd ? { kind: 'running', target: clip(cmd) } : { kind: 'tool', target: name }
    }
    case 'search': {
      const q = str(input, 'pattern') || str(input, 'query')
      return q ? { kind: 'searching', target: clip(q) } : { kind: 'tool', target: name }
    }
    case 'web':
      if (n === 'websearch') return { kind: 'webSearch' }
      return str(input, 'url') ? { kind: 'fetching', target: clip(hostOf(str(input, 'url'))) } : { kind: 'webSearch' }
    case 'agent': {
      const d = str(input, 'description')
      return d ? { kind: 'agent', target: clip(d) } : { kind: 'agent' }
    }
    default:
      return { kind: 'tool', target: clip(n.startsWith('mcp__') ? n.split('__').slice(2).join('__') || name : name) }
  }
}

/**
 * What the turn is doing, from its last entry. `awaitingInput`: the run is
 * blocked on a permission prompt or a question.
 */
export function streamStatus(last: StatusEntry | undefined, awaitingInput: boolean): StreamStatus {
  if (awaitingInput) {
    if (last?.kind === 'tool' && (last.name || '').toLowerCase() === 'askuserquestion' && !last.result) {
      return { kind: 'question' }
    }
    return { kind: 'permission' }
  }
  if (!last) return { kind: 'thinking' }
  if (last.kind === 'tool' && !last.result) return toolStatus(last.name ?? '', last.input)
  if (last.kind === 'text' && last.streaming) return { kind: 'answering' }
  return { kind: 'thinking' }
}

/** Seconds since `since` (epoch ms), never negative. */
export function elapsedSeconds(since: number, now: number): number {
  return Math.max(0, Math.floor((now - since) / 1000))
}

/** A compact token count: 950, 1.2k, 12k, 1.3M. */
export function compactTokens(n: number): string {
  if (n < 1000) return String(Math.round(n))
  if (n < 10_000) return `${(n / 1000).toFixed(1).replace(/\.0$/, '')}k`
  if (n < 1_000_000) return `${Math.round(n / 1000)}k`
  return `${(n / 1_000_000).toFixed(1).replace(/\.0$/, '')}M`
}
