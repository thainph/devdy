/**
 * Remote Controller: a conductor's workers strip (host feature
 * `conductor_workers`). Pure helpers — the reactive state lives in
 * `src/controller/conductorStore.ts`, the UI in `WorkersChip.vue` / `WorkersSheet.vue`.
 */

/** Host bounds for the worker cap (`conductor/commands.rs`). */
export const MIN_MAX_WORKERS = 1
export const MAX_MAX_WORKERS = 100

/** The fields of a `ConductorWorkerInfo` these helpers read. */
export interface WorkerLike {
  id: string
  /** `running` | `idle` | `failed` | `cancelled` | `interrupted`. */
  status: string
  awaiting_permission?: boolean
  role_label?: string | null
  title?: string | null
  engine: string
  model?: string | null
}

/** Blocked on a prompt: the Host said so, or this device holds one for it. */
export function workerAwaiting(w: WorkerLike, pendingRunIds: ReadonlySet<string>): boolean {
  return !!w.awaiting_permission || pendingRunIds.has(w.id)
}

/** The strip's order: waiting on the user first, then running, then the rest —
 * each group keeps the Host's order (newest activity first). */
export function stripRows<T extends WorkerLike>(
  workers: readonly T[],
  pendingRunIds: ReadonlySet<string>,
): Array<T & { awaiting: boolean }> {
  const rank = (w: T & { awaiting: boolean }) => (w.awaiting ? 0 : w.status === 'running' ? 1 : 2)
  return workers
    .map((w, i) => ({ row: { ...w, awaiting: workerAwaiting(w, pendingRunIds) }, i }))
    .sort((a, b) => rank(a.row) - rank(b.row) || a.i - b.i)
    .map((x) => x.row)
}

/** Counts for the collapsed strip: "2/5 running · 1 waiting". */
export function workerSummary(
  workers: readonly WorkerLike[],
  pendingRunIds: ReadonlySet<string>,
): { total: number; running: number; awaiting: number } {
  let running = 0
  let awaiting = 0
  for (const w of workers) {
    if (w.status === 'running') running++
    if (workerAwaiting(w, pendingRunIds)) awaiting++
  }
  return { total: workers.length, running, awaiting }
}

/** "role · title", either part alone, else the short run id. */
export function workerLabel(w: WorkerLike): string {
  const role = w.role_label?.trim()
  const title = w.title?.trim()
  if (role && title) return `${role} · ${title}`
  return role || title || w.id.slice(0, 8)
}

/** Compact model pill: `claude-sonnet-4-6[1m]` → `sonnet-4-6`; the engine when
 * the worker has no recorded model. */
export function modelPill(w: WorkerLike): string {
  const model = w.model?.trim()
  if (!model) return w.engine
  return model.replace(/^claude-/, '').replace(/\[[^\]]*\]$/, '')
}

/** A cap the Host accepts. */
export function clampMaxWorkers(n: number): number {
  if (!Number.isFinite(n)) return MIN_MAX_WORKERS
  return Math.min(MAX_MAX_WORKERS, Math.max(MIN_MAX_WORKERS, Math.round(n)))
}

/** Where Back goes from `runId`: its conductor when it is a worker, else null
 * (the run browser). */
export function parentConductor(runId: string | null, parentOf: Readonly<Record<string, string>>): string | null {
  if (!runId) return null
  return parentOf[runId] ?? null
}
