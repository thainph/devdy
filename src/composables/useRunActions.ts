// What can be done to a run from the session screen: Stop, re-fetch its issue
// / PR content, the History row's (or a conductor worker's) right-click menu
// — RunActionItems: pop out, links, log, rename, pin, protect, read / unread,
// resume, delete — inline rename, drag-to-pin, and Clear all.
import { computed, nextTick, ref, type ComponentPublicInstance, type Ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { useRouter } from 'vue-router'
import { invoke } from '@/lib/tauri'
import type { Project } from '@/stores/projects'
import { useRunsStore, type RunRecord } from '@/stores/runs'
import { useLiveRunsStore } from '@/stores/liveRuns'
import { useConductorStore } from '@/stores/conductor'
import { useWorkspaceTabsStore } from '@/stores/workspaceTabs'
import { useInterruptedRunsStore } from '@/stores/interruptedRuns'
import { menuPoint } from '@/components/dashboard/SessionMenu.vue'
import { openSurface } from '@/lib/surfaceOpen'
import { IS_SESSION_WINDOW } from '@/lib/windowMode'
import type { useScrollMemory } from '@/composables/useScrollMemory'
import type { useRunHistoryList } from '@/composables/useRunHistoryList'
import type { useRunIssueFetch } from '@/composables/useRunIssueFetch'
import type { useRunLauncher } from '@/composables/useRunLauncher'
import { useConfirm } from '@/composables/useConfirm'
import { usePrompt } from '@/composables/usePrompt'
import { useToast } from '@/composables/useToast'

export function useRunActions(deps: {
  projectId: Readonly<Ref<string>>
  project: Readonly<Ref<Project | undefined>>
  currentRunId: Ref<string | null>
  /** The run named by the route. */
  activeRunId: Readonly<Ref<string | undefined>>
  historyList: ReturnType<typeof useRunHistoryList>
  issueFetch: ReturnType<typeof useRunIssueFetch>
  launcher: ReturnType<typeof useRunLauncher>
  scrollMemory: ReturnType<typeof useScrollMemory>
  popoutSession: (runId: string) => Promise<void>
}) {
  const { projectId, project, currentRunId, activeRunId, scrollMemory, popoutSession } = deps
  const { runLabel, runGithubUrl, openRunInBrowser, runIsUnread, historyRows } = deps.historyList
  const { fetchError, inputContent, inputContentError, inputContentRunId, loadInputContent } = deps.issueFetch
  const { setLocalRunStatus } = deps.launcher
  // The actions menu leaves out what a session pop-out can't do (see RunView).
  const isSessionWindow = IS_SESSION_WINDOW
  const { t } = useI18n()
  const router = useRouter()
  const { confirm } = useConfirm()
  const { prompt } = usePrompt()
  const { toast } = useToast()
  const runsStore = useRunsStore()
  const live = useLiveRunsStore()
  const conductorStore = useConductorStore()
  const tabsStore = useWorkspaceTabsStore()
  const interruptedRuns = useInterruptedRunsStore()

  // Re-fetch fresh PR/issue content from GitHub and overwrite this run's input
  // markdown IN PLACE. The existing AI result (output/session) is preserved so
  // the user can keep working on it with the refreshed context.
  async function handleRefetch(sourceRunId: string) {
    fetchError.value = null
    refetchingRunId.value = sourceRunId
    try {
      await runsStore.refetchRun(sourceRunId)
      // Force-refresh the input markdown shown in the view (output untouched).
      if (inputContentRunId.value === sourceRunId) {
        inputContentRunId.value = null
        await loadInputContent(sourceRunId)
      }
    } catch (e) {
      fetchError.value = String(e)
    } finally {
      refetchingRunId.value = null
    }
  }

  async function handleCancel() {
    if (!currentRunId.value) return
    const id = currentRunId.value
    try {
      await runsStore.cancelRun(id)
      live.setStatus(id, 'cancelled')
      setLocalRunStatus(id, 'cancelled')
    } catch (e) {
      toast.error(String(e))
    }
  }

  const deletingRunId = ref<string | null>(null)
  const refetchingRunId = ref<string | null>(null)
  const clearingAll = ref(false)
  const pinningRunId = ref<string | null>(null)
  const protectingRunId = ref<string | null>(null)
  // The History row's right-click menu (the run it was opened on).
  /** `worker`: opened from the conductor's worker panel, not a History row. */
  const runMenu = ref<{ open: boolean; x: number; y: number; run: RunRecord | null; worker: boolean }>({
    open: false, x: 0, y: 0, run: null, worker: false,
  })
  function openRunMenu(run: RunRecord, e: MouseEvent, worker = false) {
    runMenu.value = { open: true, ...menuPoint(e), run, worker }
  }
  /** A worker row's right-click: the same menu as its History row. A worker in
   * another project isn't in `runs` — its cached meta row stands in. */
  function openWorkerMenu(workerId: string, e: MouseEvent) {
    const run = runsStore.runs.find((r) => r.id === workerId) ?? runsStore.runMeta.get(workerId)
    if (run) openRunMenu(run, e, true)
  }
  function closeRunMenu() {
    runMenu.value = { ...runMenu.value, open: false }
  }
  // A History row's right-click (the rail emits its id).
  function onHistoryRowMenu(runId: string, e: MouseEvent) {
    const run = runsStore.runs.find((r) => r.id === runId)
    if (run) openRunMenu(run, e)
  }
  const actionsMenuRunId = computed(() => (runMenu.value.open ? runMenu.value.run?.id ?? null : null))
  /** The run's action handlers, each closing the menu before it acts. For a
   * worker: rename asks in a dialog (History's inline rename lives on a History
   * row the worker may not have), and the worker panel is re-read afterwards so
   * its title / presence follow the change. */
  function runMenuHandlers(run: RunRecord) {
    const worker = runMenu.value.worker
    const handlers: Record<string, (...a: never[]) => unknown> = runActionHandlers(run)
    if (worker) handlers.rename = () => renameWorker(run)
    return Object.fromEntries(
      Object.entries(handlers).map(([k, fn]) => [k, async (...args: unknown[]) => {
        closeRunMenu()
        await (fn as (...a: unknown[]) => unknown)(...args)
        if (worker) void conductorStore.refreshDetail()
      }]),
    )
  }
  async function renameWorker(run: RunRecord) {
    const title = await prompt({ title: t('run.rename'), label: t('run.runNamePlaceholder'), initialValue: run.title ?? runLabel(run) })
    if (title !== null) await applyRename(run.id, title)
  }

  // Inline rename state for the History list.
  const renamingRunId = ref<string | null>(null)
  const renameDraft = ref('')
  const renameInputEl = ref<HTMLInputElement | null>(null)
  // Only one rename overlay is rendered at a time (v-if on the matching run id),
  // so this ref always points at the active input (or null when none is open).
  function setRenameInputRef(el: Element | ComponentPublicInstance | null) {
    renameInputEl.value = (el as HTMLInputElement | null) ?? null
  }

  function startRename(run: RunRecord) {
    renamingRunId.value = run.id
    renameDraft.value = run.title ?? runLabel(run)
    nextTick(() => {
      renameInputEl.value?.focus()
      renameInputEl.value?.select()
    })
  }

  // Copy the absolute path of this run/session's log file to the clipboard.
  async function copyLogPath(run: RunRecord) {
    try {
      const path = await runsStore.getRunLogPath(run.id)
      if (!path) { toast.info(t('run.noLogFileYet')); return }
      await navigator.clipboard.writeText(path)
      toast.success(t('run.logPathCopied'))
    } catch (e) {
      toast.error(String(e))
    }
  }

  // Copy this run/session's Devdy run ID to the clipboard — the id the devdy MCP
  // (session_read) uses to load the session.
  async function copySessionId(run: RunRecord) {
    try {
      await navigator.clipboard.writeText(run.id)
      toast.success(t('run.sessionIdCopied'))
    } catch (e) {
      toast.error(String(e))
    }
  }

  // Open this run/session's log file in a standalone file viewer window.
  async function viewLogFile(run: RunRecord) {
    const p = project.value
    if (!p) return
    try {
      const path = await runsStore.getRunLogPath(run.id)
      if (!path) { toast.info(t('run.noLogFileYet')); return }
      await openSurface('file', { projectPath: p.path, path })
    } catch (e) {
      toast.error(String(e))
    }
  }

  function cancelRename() {
    renamingRunId.value = null
    renameDraft.value = ''
  }

  async function commitRename(runId: string) {
    if (renamingRunId.value !== runId) return
    try {
      await applyRename(runId, renameDraft.value)
    } finally {
      cancelRename()
    }
  }

  /** Save a run's title; no change (or empty for a run without one) is a no-op. */
  async function applyRename(runId: string, value: string) {
    const title = value.trim()
    const run = runsStore.runs.find(r => r.id === runId)
    if (run && title === (run.title ?? '')) return
    try {
      await runsStore.renameRun(runId, title)
      toast.success(t('run.runRenamed'))
    } catch (err) {
      toast.error(String(err))
    }
  }

  // ── Run actions (RunActionItems: the History row's right-click menu) ───────

  function runActionProps(run: RunRecord) {
    return {
      run,
      isSessionWindow,
      githubUrl: runGithubUrl(run),
      unread: runIsUnread(run),
      stoppable: true,
      resumable: run.status === 'interrupted',
      busy: {
        refetching: refetchingRunId.value === run.id,
        pinning: pinningRunId.value === run.id,
        protecting: protectingRunId.value === run.id,
        deleting: deletingRunId.value === run.id,
      },
    }
  }

  function runActionHandlers(run: RunRecord) {
    return {
      popout: () => popoutSession(run.id),
      openGithub: () => openRunInBrowser(run),
      refetch: () => handleRefetch(run.id),
      copyLogPath: () => copyLogPath(run),
      copyId: () => copySessionId(run),
      viewLog: () => viewLogFile(run),
      rename: () => startRename(run),
      togglePin: () => handleTogglePin(run),
      toggleProtect: () => handleToggleProtect(run),
      delete: () => handleDeleteRun(run.id),
      markRead: (read: boolean) => handleMarkRead(run, read),
      copyLink: () => copyRunLink(run),
      stop: () => handleStopRun(run),
      resumeInterrupted: () => handleResumeInterrupted(run),
    }
  }

  /** History menu: mark a finished run read / unread (persisted, shared with the Dashboard). */
  async function handleMarkRead(run: RunRecord, read: boolean) {
    run.unread = !read
    try {
      if (read) {
        live.markSeen(run.id)
        await invoke('mark_run_seen', { runId: run.id })
      } else {
        await invoke('mark_run_unread', { runId: run.id })
      }
    } catch (err) {
      run.unread = read
      toast.error(String(err))
    }
  }

  async function copyRunLink(run: RunRecord) {
    const url = runGithubUrl(run)
    if (!url) return
    try {
      await navigator.clipboard.writeText(url)
      toast.success(t('dashboard.history.menu.linkCopied'))
    } catch (e) {
      toast.error(String(e))
    }
  }

  /** History menu: resume a session stopped by a crash / power loss, with the
   * recovery follow-up (a conductor brings its interrupted workers). */
  async function handleResumeInterrupted(run: RunRecord) {
    try {
      const report = await interruptedRuns.resume([run.id])
      const own = report.results.find((r) => r.run_id === run.id)
      if (own?.outcome === 'not_resumable') toast.error(t('recovery.toast.notResumable'))
      else if (own?.outcome === 'failed') toast.error(own.error ?? t('recovery.toast.partial', { n: 1 }))
    } catch (e) {
      toast.error(String(e))
    }
  }

  /** History menu: stop a running session (any row, not only the one on screen). */
  async function handleStopRun(run: RunRecord) {
    const ok = await confirm({
      title: t('dashboard.history.menu.stopTitle'),
      message: t('dashboard.history.menu.stopMessage', { name: runLabel(run) }),
      confirmLabel: t('dashboard.history.menu.stop'),
    })
    if (!ok) return
    try {
      await runsStore.cancelRun(run.id)
    } catch (e) {
      toast.error(String(e))
    }
  }

  async function handleTogglePin(run: RunRecord) {
    pinningRunId.value = run.id
    const willPin = !run.pinned
    try {
      await runsStore.setRunPinned(run.id, willPin)
      toast.success(willPin ? t('run.runPinned') : t('run.runUnpinned'))
    } catch (err) {
      toast.error(String(err))
    } finally {
      pinningRunId.value = null
    }
  }

  // A History row was dragged (RunHistoryRail `pin-move`): pin it at `index`
  // among the other pinned rows on screen, or unpin it (`index` null). The
  // on-screen rows may be narrowed by search, so the drop is anchored to the
  // visible neighbour and applied to the project's full pinned order.
  async function handlePinMove(runId: string, index: number | null) {
    try {
      if (index === null) {
        await runsStore.setRunPinned(runId, false)
        toast.success(t('run.runUnpinned'))
        return
      }
      const run = runsStore.runs.find((r) => r.id === runId)
      if (!run) return
      const wasPinned = run.pinned
      const visible = historyRows.value.filter((r) => r.pinned && r.id !== runId).map((r) => r.id)
      const order = runsStore.runs
        .filter((r) => r.pinned && r.project_id === run.project_id && r.id !== runId)
        .map((r) => r.id)
      const before = visible[index]
      const after = visible[visible.length - 1]
      const at = before ? order.indexOf(before) : after ? order.indexOf(after) + 1 : order.length
      order.splice(at < 0 ? order.length : at, 0, runId)
      await runsStore.reorderPinnedRuns(run.project_id, order)
      if (!wasPinned) toast.success(t('run.runPinned'))
    } catch (err) {
      toast.error(String(err))
    }
  }

  async function handleToggleProtect(run: RunRecord) {
    protectingRunId.value = run.id
    const willProtect = !run.protected
    try {
      await runsStore.setRunProtected(run.id, willProtect)
      toast.success(willProtect ? t('run.runProtected') : t('run.runUnprotected'))
    } catch (err) {
      toast.error(String(err))
    } finally {
      protectingRunId.value = null
    }
  }

  function clearActiveRunState() {
    if (currentRunId.value) live.discard(currentRunId.value)
    currentRunId.value = null
    inputContent.value = ''
    inputContentRunId.value = null
    inputContentError.value = null
  }

  async function handleDeleteRun(runId: string) {
    const run = runsStore.runs.find(r => r.id === runId)
    const label = run ? runLabel(run) : t('run.thisRun')
    if (!(await confirm({
      title: t('run.deleteRunTitle'),
      message: t('run.deleteRunMessage', { label }),
      confirmLabel: t('common.delete'),
    }))) return
    deletingRunId.value = runId
    try {
      const leftover = await runsStore.deleteRun(runId)
      if (currentRunId.value === runId) {
        clearActiveRunState()
      } else {
        live.discard(runId)
      }
      // Forget the deleted run so its project tab won't resume onto it, and
      // navigate away from a deep-linked deleted run so the URL stays consistent.
      tabsStore.forgetRun(runId)
      scrollMemory.forget(runId)
      if (activeRunId.value === runId) {
        router.replace(`/projects/${projectId.value}`)
      }
      if (leftover.length) {
        toast.error(t('run.runDeletedWithLeftovers', { count: leftover.length, paths: leftover.join('\n') }))
      } else {
        toast.success(t('run.runDeleted'))
      }
    } catch (err) {
      toast.error(String(err))
    } finally {
      deletingRunId.value = null
    }
  }

  async function handleClearAllRuns() {
    if (runsStore.runs.length === 0) return
    if (!(await confirm({
      title: t('run.deleteAllRunsTitle'),
      message: t('run.deleteAllRunsMessage'),
      confirmLabel: t('run.deleteAll'),
    }))) return
    clearingAll.value = true
    try {
      await runsStore.deleteAllRuns(projectId.value)
      clearActiveRunState()
      if (activeRunId.value) {
        router.replace(`/projects/${projectId.value}`)
      }
      toast.success(t('run.allRunsDeleted'))
    } catch (err) {
      toast.error(String(err))
    } finally {
      clearingAll.value = false
    }
  }

  return {
    handleCancel,
    clearingAll,
    runMenu,
    openWorkerMenu,
    closeRunMenu,
    onHistoryRowMenu,
    actionsMenuRunId,
    runMenuHandlers,
    renamingRunId,
    renameDraft,
    setRenameInputRef,
    cancelRename,
    commitRename,
    runActionProps,
    handlePinMove,
    handleClearAllRuns,
  }
}
