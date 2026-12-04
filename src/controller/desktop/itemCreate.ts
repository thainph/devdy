/**
 * "New todo / note" from anywhere in the web desktop layout (⌥⌘N, the command
 * palette): the web side of the desktop's lib/itemWindow `openItemCreate`. The
 * request waits here until the Todos / Notes pane of its kind takes it (the
 * pane may only mount once the tab opens) and shows its create form, captured
 * from the session on screen when there is one.
 */
import { readonly, ref } from 'vue'
import type { SurfaceParams } from '@/lib/surfaces'
import type { SurfaceRef } from '@/lib/remoteDesktop/surfaceHash'

export interface WebItemCreateRequest {
  /** Bumps per request, so asking twice re-opens the form. */
  id: number
  kind: 'todo' | 'note'
  projectId: string | null
  /** The session it is captured from (a `captured` link once saved). */
  runId: string | null
}

const pending = ref<WebItemCreateRequest | null>(null)
let seq = 0

export const itemCreateRequest = readonly(pending)

export function requestItemCreate(
  kind: 'todo' | 'note',
  context: { projectId: string | null; runId: string | null },
): void {
  pending.value = { id: ++seq, kind, projectId: context.projectId, runId: context.runId }
}

/** The pending request for `kind`, taken (it is answered once). */
export function takeItemCreate(kind: 'todo' | 'note'): WebItemCreateRequest | null {
  const r = pending.value
  if (!r || r.kind !== kind) return null
  pending.value = null
  return r
}

/**
 * Open the Todos / Notes tab on a new item, captured from the session on
 * screen (its project, and the run once it has one) — or with no context.
 */
export function openWebItemCreate(
  router: { left: { readonly value: SurfaceRef }; openSurface: (kind: 'todos' | 'notes', params?: SurfaceParams) => void },
  kind: 'todo' | 'note',
): void {
  const l = router.left.value
  const context =
    l.kind === 'project' ? { projectId: l.projectId, runId: l.runId ?? null } : { projectId: null, runId: null }
  requestItemCreate(kind, context)
  router.openSurface(kind === 'todo' ? 'todos' : 'notes', context.projectId ? { projectId: context.projectId } : {})
}
