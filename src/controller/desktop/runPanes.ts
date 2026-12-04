/**
 * The run panes on screen in the desktop layout (one, or two while split), so
 * the layout can answer the session (`SessionLayout.composerFor` /
 * `onOutboxStarted`) and the store keeps every shown transcript. Each RunPane
 * registers itself while mounted.
 */
import { reactive } from 'vue'
import type { ComposerState } from '../session'

export interface RunPaneHandle {
  /** The run the pane shows (null: a project with no session open). */
  runId(): string | null
  /** Its composer selection, for a turn the outbox sends. */
  composer(): ComposerState
  /** An outbox turn was accepted for its run (it now runs). */
  outboxStarted?(): void
}

const panes = reactive(new Set<RunPaneHandle>())

/** Register a pane; returns the disposer. */
export function registerRunPane(pane: RunPaneHandle): () => void {
  panes.add(pane)
  return () => panes.delete(pane)
}

/** Every run on screen in a run pane (reactive). */
export function runPaneRunIds(): string[] {
  const out: string[] = []
  for (const p of panes) {
    const id = p.runId()
    if (id && !out.includes(id)) out.push(id)
  }
  return out
}

function paneOf(runId: string): RunPaneHandle | undefined {
  for (const p of panes) if (p.runId() === runId) return p
  return undefined
}

/** `SessionLayout.composerFor`: the composer state of a run on screen. */
export function runPaneComposer(runId: string): ComposerState | null {
  return paneOf(runId)?.composer() ?? null
}

/** `SessionLayout.onOutboxStarted`. */
export function runPaneOutboxStarted(runId: string): void {
  paneOf(runId)?.outboxStarted?.()
}
