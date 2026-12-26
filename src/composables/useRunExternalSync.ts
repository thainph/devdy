// Keeping the run view in step with what changes outside Devdy: sessions
// created or continued by the claude / codex CLIs (or VS Code), the on-disk log
// of the run on screen when the window comes back, and a Codex account whose
// login lapsed mid-run.
import { onUnmounted, type Ref, type ShallowRef } from 'vue'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { useRunsStore } from '@/stores/runs'
import { useConductorStore } from '@/stores/conductor'
import { useCodexAccountsStore } from '@/stores/codexAccounts'
import type { RunTranscript } from '@/lib/runTranscript'

export function useRunExternalSync(deps: {
  projectId: Readonly<Ref<string>>
  currentRunId: Readonly<Ref<string | null>>
  transcriptRef: ShallowRef<RunTranscript | null>
  codexNeedsLoginAccountId: Ref<string | null>
}) {
  const { projectId, currentRunId, transcriptRef, codexNeedsLoginAccountId } = deps
  const runsStore = useRunsStore()
  const conductorStore = useConductorStore()
  const codexAccounts = useCodexAccountsStore()

  // When the window regains focus, the run on screen may have been continued
  // outside Devdy (claude CLI / VS Code extension write to the same session
  // transcript). Re-read its on-disk log so those external turns show up.
  // Skip live sessions — those stream their own updates in real time.
  let sessionsChangedUnlisten: UnlistenFn | null = null
  let codexNeedsLoginUnlisten: UnlistenFn | null = null

  // `force` = the on-disk transcript actually changed (the sessions:changed file
  // watcher fired). Either way a live run is left alone (it streams its own
  // updates), and an unchanged log costs a stat.
  async function refreshViewedRunOnFocus(_force = false) {
    // Never moves what's on screen: changed records are offered below.
    await transcriptRef.value?.refreshFromDisk()
  }

  // Wrapper for the window 'focus' event: the DOM passes an Event as the first
  // arg, which must not be read as `force` (it's truthy).
  function onAppFocus() {
    void refreshViewedRunOnFocus(false)
    // Safety-net for the event-driven conductor panel: catch any `conductor:changed`
    // event that may have been missed while the window was in the background.
    if (conductorStore.selectedId) void conductorStore.refreshDetail()
  }

  // Called from the view's onMounted once the run is loaded. `disposed()`: the
  // view was unmounted meanwhile — a listener that resolves after that must not
  // stay attached.
  async function listenExternalChanges(disposed: () => boolean) {
    // Mirror in any sessions created/continued outside Devdy while it was closed
    // (both engines), then surface them in the sidebar.
    Promise.all([
      runsStore.reconcileClaudeSessions(projectId.value).catch(() => 0),
      runsStore.reconcileCodexSessions(projectId.value).catch(() => 0),
    ]).then(([a, b]) => { if (a + b > 0) runsStore.fetchRuns(projectId.value) })

    // Live mirror: the backend watches the shared Claude transcript store and
    // emits this when a session changes (new turns from the CLI / VS Code, or a
    // brand-new external session). Refetch the list and reload the viewed run.
    const unlistenSessions = await listen<{ project_id: string; run_id?: string }>(
      'sessions:changed',
      (event) => {
        if (event.payload?.project_id !== projectId.value) return
        // Always refresh the sidebar list. Only reload the on-screen log when the
        // run that changed is the one being viewed — other sessions in the project
        // changing shouldn't force a reload of the open conversation.
        runsStore.fetchRuns(projectId.value)
        if (event.payload.run_id && event.payload.run_id === currentRunId.value) {
          refreshViewedRunOnFocus(true)
        }
      },
    )
    if (disposed()) unlistenSessions()
    else sessionsChangedUnlisten = unlistenSessions

    // When a Codex run encounters codex_not_logged_in, the backend marks the
    // account needs_login and fires this event. Re-fetch to get the updated status.
    const unlistenCodexNeedsLogin = await listen<{ run_id: string; account_id?: string | null }>(
      'codex_account_needs_login',
      (event) => {
        if (event.payload.run_id !== currentRunId.value) return
        if (event.payload.account_id) codexNeedsLoginAccountId.value = event.payload.account_id
        codexAccounts.fetch().catch(() => {})
        runsStore.fetchRuns(projectId.value).catch(() => {})
      },
    )
    if (disposed()) unlistenCodexNeedsLogin()
    else codexNeedsLoginUnlisten = unlistenCodexNeedsLogin
  }

  onUnmounted(() => {
    sessionsChangedUnlisten?.()
    sessionsChangedUnlisten = null
    codexNeedsLoginUnlisten?.()
    codexNeedsLoginUnlisten = null
  })

  return { listenExternalChanges, onAppFocus }
}
