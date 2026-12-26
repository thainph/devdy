// Moving between runs from the run view: in place (in the run's own project
// when it lives elsewhere), from a list, or popped out into its own window.
import type { Ref } from 'vue'
import { useRouter } from 'vue-router'
import { useRunsStore } from '@/stores/runs'
import { useConductorStore } from '@/stores/conductor'
import { useChatDraftsStore } from '@/stores/chatDrafts'
import { openSessionWindow } from '@/lib/sessionWindow'

export function useRunNavigation(deps: {
  projectId: Readonly<Ref<string>>
  currentRunId: Readonly<Ref<string | null>>
  /** The run the transcript on screen belongs to. */
  transcriptRunId: () => string | null | undefined
  loadRunLog: (runId: string) => Promise<void>
}) {
  const { projectId, currentRunId, transcriptRunId, loadRunLog } = deps
  const router = useRouter()
  const runsStore = useRunsStore()
  const conductorStore = useConductorStore()
  const draftsStore = useChatDraftsStore()

  // Open a worker session (from the conductor sidebar) IN-PLACE, replacing the main
  // view in the current window — the worker panel stays visible (anchored to the
  // conductor, see conductorAnchorId) so the user can hop between workers or back to
  // the conductor without a forest of OS windows.
  async function openSession(runId: string) {
    if (!runId) return
    // A worker may run in another project than its conductor (and vice versa when
    // hopping back): route to the run's own project so the header, accounts and
    // file list follow it. The project change remounts RunView, which loads the run.
    const owner = runOwnerProjectId(runId)
    if (owner && owner !== projectId.value) {
      await router.replace({ name: 'project-run-detail', params: { projectId: owner, runId } }).catch(() => {})
      return
    }
    await selectRun(runId)
  }

  // Open a run picked from a list. The one already on screen is left as it is:
  // loading it again blanks the transcript and drops the reader at the top.
  async function selectRun(runId: string) {
    if (runId === currentRunId.value && transcriptRunId() === runId) return
    await loadRunLog(runId)
  }
  // The project a run belongs to, from whatever already knows it: the run list,
  // the open conductor's worker rows, or the conductor session itself.
  function runOwnerProjectId(runId: string): string | undefined {
    const detail = conductorStore.detail
    return (
      runsStore.runMeta.get(runId)?.project_id ??
      detail?.workers.find((w) => w.worker_id === runId)?.project_id ??
      (detail?.session?.id === runId ? detail.session.project_id : undefined)
    )
  }
  // Secondary action: pop a worker out into its OWN OS window (one window per run),
  // for watching several workers side by side. Clicking the same worker again just
  // focuses the window already showing it.
  async function popoutSession(runId: string) {
    if (!runId) return
    // The new window restores the draft from localStorage; write any pending one.
    draftsStore.flush()
    await openSessionWindow(projectId.value, runId)
  }

  return { openSession, selectRun, popoutSession }
}
