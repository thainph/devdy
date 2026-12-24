// The sessions linked to a Slack thread / note / todo in the Remote Control
// web layout: the Host's `linked_runs` wire rows as the desktop's SessionLink
// (what LinkedSessionsMenu renders). Pure: no Vue / Tauri imports, so it is
// unit-tested (src/lib/__tests__/remoteLinks.test.mjs).
import type { LinkKind } from '../linkReference.ts'
import type { SessionLink, SessionLinkSource } from '../sessionLinks.ts'
import type { LinkedRunInfo } from '../../controller/protocol.ts'

const SOURCES: readonly SessionLinkSource[] = ['manual', 'picker', 'created_from_thread', 'created_from_item', 'captured']
const STATUSES: readonly SessionLink['status'][] = ['fetched', 'running', 'done', 'failed', 'cancelled', 'interrupted']

/** Where a target's linked sessions are kept: `<kind>:<id>`. */
export function linkKey(kind: LinkKind, id: string): string {
  return `${kind}:${id}`
}

/** One wire row as the desktop's SessionLink. An unknown source reads as
 * `manual`, an unknown status (e.g. a raw `error`) as `failed`. */
export function toSessionLink(w: LinkedRunInfo): SessionLink {
  const source = (SOURCES as readonly string[]).includes(w.source) ? (w.source as SessionLinkSource) : 'manual'
  const status = (STATUSES as readonly string[]).includes(w.status)
    ? (w.status as SessionLink['status'])
    : w.status === 'error'
      ? 'failed'
      : 'fetched'
  return {
    runId: w.run_id,
    projectId: w.project_id,
    source,
    linkedAt: w.linked_at,
    title: w.title,
    runType: w.run_type,
    refNumber: w.ref_number,
    status,
    engine: w.engine,
    lastActivityAt: w.last_activity_at,
  }
}

/** A target's rows, in the Host's order (most recently active first). */
export function toSessionLinks(rows: readonly LinkedRunInfo[]): SessionLink[] {
  return rows.map(toSessionLink)
}

/** The composer key the web RunPane keeps a run's draft under (RunPane.vue). */
export function runDraftKey(runId: string): string {
  return `remote:${runId}`
}
