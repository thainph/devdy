/**
 * Pure helpers for the Engine Manager UI. No Tauri or Pinia dependencies —
 * keeps them testable with node:test.
 */

import type { EngineId, EngineState } from '@/stores/engines'

// ------------------------------------------------------------------ format --

/** Formats bytes into a human-readable string (B / KB / MB / GB). */
export function formatBytes(bytes: number): string {
  if (bytes === 0) return '0 B'
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(0)} MB`
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`
}

/** Formats a byte count as a compact "X MB" string (always MB for sizes > 1 MB). */
export function formatMB(bytes: number): string {
  return formatBytes(bytes)
}

// ------------------------------------------------------------------ states --

/** Returns true when this engine state means an install is actively running. */
export function isInstalling(state: EngineState): boolean {
  return state === 'installing'
}

/** Returns true when the engine is fully ready. */
export function isReady(state: EngineState): boolean {
  return state === 'ok'
}

/** Returns true when the state maps to an error that offers a "Retry" action. */
export function isRetryable(state: EngineState): boolean {
  return state === 'broken' || state === 'error'
}

// ----------------------------------------------------------------- i18n map --

/**
 * Maps an `EngineError.code` to an i18n key suffix under `engines.banner.*`
 * so the UI can display a localised explanation.
 */
export function errorCodeToBannerKey(
  code: string,
): 'updating' | 'missing' | 'error' | 'unsupported' {
  if (code === 'engine_installing' || code === 'engine_outdated') return 'updating'
  if (code === 'engine_missing') return 'missing'
  if (code === 'engine_unsupported_platform') return 'unsupported'
  return 'error'
}

/** Engine error codes with their own message under `engines.errors.*`. */
const ENGINE_ERROR_MESSAGE_CODES = new Set(['engine_in_use', 'engine_installing'])

/**
 * The `code` of a failed engine command: Tauri rejects with the serialized
 * `{ code, engine, message }` (an object, or its JSON as a string). Null when
 * the error is not an engine error.
 */
export function engineErrorCode(e: unknown): string | null {
  let v: unknown = e
  if (typeof e === 'string') {
    try { v = JSON.parse(e) } catch { return null }
  }
  const code = (v as { code?: unknown } | null)?.code
  return typeof code === 'string' && code.startsWith('engine_') ? code : null
}

/** i18n key of the message for a failed engine action (never the raw text). */
export function engineErrorMessageKey(e: unknown): string {
  const code = engineErrorCode(e)
  return code && ENGINE_ERROR_MESSAGE_CODES.has(code) ? `engines.errors.${code}` : 'engines.errors.generic'
}

/**
 * Whether an `engine://progress` event applies to an engine in `state`: always
 * while it shows `installing`; otherwise too (an install the background updater
 * started, before the UI saw it begin) unless the user just cancelled that
 * engine's install — a late event of the cancelled job must not revive it.
 */
export function shouldApplyProgress(state: EngineState, cancelled: boolean): boolean {
  return state === 'installing' || !cancelled
}

/** Maps an engine state to its badge tone for StatusBadge / Badge. */
export function stateToBadgeTone(
  state: EngineState,
): 'success' | 'warning' | 'info' | 'error' | 'muted' {
  switch (state) {
    case 'ok': return 'success'
    case 'installing': return 'info'
    case 'outdated': return 'warning'
    case 'missing': return 'muted'
    case 'broken':
    case 'error': return 'error'
    case 'checking': return 'muted'
    default: return 'muted'
  }
}

// ------------------------------------------------------------------ engine names --

const ENGINE_DISPLAY_NAMES: Record<EngineId, string> = {
  claude: 'Claude Code',
  codex: 'Codex',
  node: 'Node.js',
}

/** Returns the user-visible display name for an engine. */
export function engineDisplayName(engine: EngineId): string {
  return ENGINE_DISPLAY_NAMES[engine] ?? engine
}

/** Returns approximate download size label for the setup screen. */
export function engineDownloadSize(engine: EngineId): string {
  switch (engine) {
    case 'claude': return '75 MB'
    case 'codex': return '60 MB'
    case 'node': return '30 MB'
    default: return '?'
  }
}

/** Returns true when the engine is required (cannot be uninstalled / skipped). */
export function isRequired(engine: EngineId): boolean {
  return engine === 'claude' || engine === 'node'
}

/**
 * Returns an i18n key when the given engine can't run, or null if it can.
 * Always requires node to be ready for any engine.
 */
export function blockReasonForEngine(
  engine: string,
  store: { canRunClaude: boolean; canRunCodex: boolean; nodeReady: boolean },
): string | null {
  if (!store.nodeReady) return 'engines.tooltip.needsEngine'
  if (engine === 'codex') return store.canRunCodex ? null : 'engines.tooltip.needsCodex'
  return store.canRunClaude ? null : 'engines.tooltip.needsEngine'
}

// ------------------------------------------------------------------ progress --

/** Returns 0–100 percentage from an install progress, or null if unknown. */
export function progressPercent(
  downloaded: number,
  total: number | null,
): number | null {
  if (total === null || total === 0) return null
  return Math.min(100, Math.round((downloaded / total) * 100))
}
