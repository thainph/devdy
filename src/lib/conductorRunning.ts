/**
 * Which conductors have a worker still running — so a conductor whose own turn
 * is over (status `done`) keeps reading as running while its workers work.
 */

export interface WorkerRowLike {
  id: string
  status: string
  conductor_run_id?: string | null
}

/**
 * `rowSets`: every run row known here. A conductor may spawn workers in OTHER
 * projects (todo_id / pr / project), so pass the cross-project cache (runMeta)
 * too, not only the on-screen project's list. A row seen twice counts once.
 * `statusOf`: the live status, preferred over the row's (possibly stale) copy.
 */
export function conductorsWithRunningWorker(
  rowSets: Iterable<Iterable<WorkerRowLike>>,
  statusOf: (runId: string) => string | undefined,
): Set<string> {
  const ids = new Set<string>()
  const seen = new Set<string>()
  for (const rows of rowSets) {
    for (const r of rows) {
      if (!r.conductor_run_id || seen.has(r.id)) continue
      seen.add(r.id)
      if ((statusOf(r.id) ?? r.status) === 'running') ids.add(r.conductor_run_id)
    }
  }
  return ids
}
