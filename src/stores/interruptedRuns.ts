// Power-loss recovery (see lib/interruptedRuns.ts): the backend calls behind the
// startup dialog and the History menu's "Resume". A resumed run announces
// itself (`run:activated`), so only dismissed runs need their local record
// patched here.
import { defineStore } from 'pinia'
import { ref } from 'vue'
import { invoke } from '@/lib/tauri'
import { useRunsStore } from '@/stores/runs'
import type { InterruptedRun, ResumeReport } from '@/lib/interruptedRuns'

let promptClaimed = false

/** True the first time only: the caller then owns the one startup prompt. */
export function claimInterruptedPrompt(): boolean {
  if (promptClaimed) return false
  promptClaimed = true
  return true
}

export const useInterruptedRunsStore = defineStore('interruptedRuns', () => {
  const runsStore = useRunsStore()
  const rows = ref<InterruptedRun[]>([])

  async function load(): Promise<InterruptedRun[]> {
    rows.value = await invoke<InterruptedRun[]>('list_interrupted_runs')
    return rows.value
  }

  function forget(ids: Iterable<string>) {
    const gone = new Set(ids)
    rows.value = rows.value.filter((r) => !gone.has(r.run_id))
  }

  /** Resume `runIds` (a conductor brings its interrupted workers). */
  async function resume(runIds: string[]): Promise<ResumeReport> {
    const report = await invoke<ResumeReport>('resume_interrupted_runs', { runIds })
    forget(report.results.filter((r) => r.outcome === 'resumed' || r.outcome === 'not_interrupted').map((r) => r.run_id))
    return report
  }

  /** Dismiss `runIds` (marked cancelled; a conductor takes its workers along). */
  async function dismiss(runIds: string[]): Promise<string[]> {
    const dismissed = await invoke<string[]>('dismiss_interrupted_runs', { runIds })
    for (const id of dismissed) {
      const run = runsStore.runs.find((r) => r.id === id)
      if (run && run.status === 'interrupted') run.status = 'cancelled'
      const meta = runsStore.runMeta.get(id)
      if (meta && meta.status === 'interrupted') meta.status = 'cancelled'
    }
    forget(dismissed)
    return dismissed
  }

  return { rows, load, resume, dismiss }
})
