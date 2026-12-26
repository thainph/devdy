// The strip on the run view's right edge: Worker (a conductor's workers),
// Messages (the session's prompts), Changed files and Bash commands, ONE panel
// open at a time, and the Bash panel's "Show in chat".
import { computed, markRaw, nextTick, onBeforeUnmount, ref, watch, type Ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { FilePen, MessageSquare, Network, SquareTerminal } from 'lucide-vue-next'
import { useRunsStore, type RunRecord } from '@/stores/runs'
import { useConductorStore } from '@/stores/conductor'
import { useUILayoutStore } from '@/stores/uiLayout'
import WorkerSidePanel from '@/components/sidePanels/WorkerSidePanel.vue'
import MessagesSidePanel from '@/components/sidePanels/MessagesSidePanel.vue'
import FilesSidePanel from '@/components/sidePanels/FilesSidePanel.vue'
import BashSidePanel from '@/components/sidePanels/BashSidePanel.vue'
import type { SidePanelDef } from '@/components/sidePanels/types'
import type { useFollowAfterSend } from '@/composables/useFollowAfterSend'
import type { useScrollJumpGuard } from '@/composables/useScrollJumpGuard'
import type { useRunConductor } from '@/composables/useRunConductor'
import type { useRunTranscriptNav } from '@/composables/useRunTranscriptNav'
import { useToast } from '@/composables/useToast'
import type { changedFiles } from '@/lib/toolFiles'
import type { bashHistory } from '@/lib/bashHistory'
import { resolveSidePanelId, revealAndFlash } from '@/lib/runViewHelpers'

export function useRunSidePanels(deps: {
  bodyNarrow: Readonly<Ref<boolean>>
  currentRunId: Readonly<Ref<string | null>>
  currentRun: Readonly<Ref<RunRecord | undefined>>
  runLabel: (run: RunRecord) => string
  conductorPanel: ReturnType<typeof useRunConductor>
  transcriptNav: ReturnType<typeof useRunTranscriptNav>
  follow: ReturnType<typeof useFollowAfterSend>
  jumpGuard: ReturnType<typeof useScrollJumpGuard>
  historyBashOffsets: Map<string, number>
  sessionChangedFiles: Readonly<Ref<ReturnType<typeof changedFiles>>>
  sessionBashCommands: Readonly<Ref<ReturnType<typeof bashHistory>>>
  tLive: Readonly<Ref<boolean>>
  openSession: (runId: string) => Promise<void>
  openWorkerMenu: (workerId: string, e: MouseEvent) => void
  openFile: (path: string, line?: number | null) => void
}) {
  const {
    bodyNarrow,
    currentRunId,
    currentRun,
    runLabel,
    follow,
    jumpGuard,
    historyBashOffsets,
    sessionChangedFiles,
    sessionBashCommands,
    tLive,
    openSession,
    openWorkerMenu,
    openFile,
  } = deps
  const {
    showWorkerPanel,
    conductorWorkers,
    shownWorkerCap,
    savingWorkerCap,
    pendingConductor,
    stepWorkerCap,
    workerSettingsOpen,
    anchorWorkerCount,
  } = deps.conductorPanel
  const {
    navTurns,
    activeTurnSeq,
    showTurnNav,
    prevTurnTarget,
    nextTurnTarget,
    jumpToSessionTurn,
    prevTurn,
    nextTurn,
    turnScrollEl,
    refreshActiveTurn,
    jumpToHistoryOffset,
  } = deps.transcriptNav
  const { t } = useI18n()
  const { toast } = useToast()
  const runsStore = useRunsStore()
  const conductorStore = useConductorStore()
  const uiLayout = useUILayoutStore()

  // ── Side panels ─────────────────────────────────────────────────────────────
  // The strip on the run view's right edge: one icon button per panel, ONE panel
  // open at a time. The open panel is a global, persisted choice (uiLayout);
  // before the user ever picks one, Worker opens for a session that has workers.
  // While the body is narrow the panel floats over the chat, starts closed and
  // its open state isn't remembered.
  const sideOverlay = ref<string | null>(null)
  watch(bodyNarrow, () => {
    sideOverlay.value = null
  })
  const WORKER_PANEL = markRaw(WorkerSidePanel)
  const MESSAGES_PANEL = markRaw(MessagesSidePanel)
  const FILES_PANEL = markRaw(FilesSidePanel)
  const BASH_PANEL = markRaw(BashSidePanel)
  // Messages / Changed files / Bash follow the run on screen — the session
  // itself or the worker opened in its place.
  const sidePanelSession = computed(() => (currentRun.value ? runLabel(currentRun.value) : null))
  const sidePanels = computed<SidePanelDef[]>(() => {
    const panels: SidePanelDef[] = []
    if (showWorkerPanel.value) {
      panels.push({
        id: 'workers',
        labelKey: 'sidePanels.workers.name',
        icon: Network,
        count: conductorWorkers.value.length,
        alert: conductorWorkers.value.some((w) => w.status === 'failed' || w.status === 'error' || w.status === 'errored'),
        component: WORKER_PANEL,
        props: {
          workers: conductorWorkers.value,
          activeWorkerId: currentRunId.value,
          conductorRunId: conductorStore.selectedId,
          cap: shownWorkerCap.value,
          savingCap: savingWorkerCap.value,
          preLaunch: pendingConductor.value,
        },
        on: {
          openSession: (id: string) => void openSession(id),
          backToConductor: () => void openSession(conductorStore.selectedId ?? ''),
          menu: openWorkerMenu,
          stepCap: stepWorkerCap,
          openSettings: () => {
            workerSettingsOpen.value = true
          },
        },
      })
    }
    const turns = navTurns.value
    panels.push({
      id: 'messages',
      labelKey: 'sidePanels.messages.name',
      icon: MessageSquare,
      count: turns.length,
      component: MESSAGES_PANEL,
      props: {
        turns,
        activeSeq: activeTurnSeq.value,
        canPrev: showTurnNav.value && prevTurnTarget(activeTurnSeq.value) >= 0,
        canNext: showTurnNav.value && nextTurnTarget(activeTurnSeq.value) < turns.length,
        session: sidePanelSession.value,
      },
      on: {
        jump: (seq: number) => void jumpToSessionTurn(seq, true),
        prev: prevTurn,
        next: nextTurn,
      },
    })
    panels.push({
      id: 'files',
      labelKey: 'sidePanels.files.name',
      icon: FilePen,
      count: sessionChangedFiles.value.length,
      component: FILES_PANEL,
      props: { files: sessionChangedFiles.value, session: sidePanelSession.value },
      on: { openFile: (path: string) => openFile(path) },
    })
    const bash = sessionBashCommands.value
    panels.push({
      id: 'bash',
      labelKey: 'sidePanels.bash.name',
      icon: SquareTerminal,
      count: bash.length,
      alert: bash.some((c) => c.status === 'failed'),
      component: BASH_PANEL,
      props: {
        commands: bash,
        runId: currentRunId.value,
        persisted: !tLive.value,
        fetchToolResult: (runId: string, toolId: string) => runsStore.getRunToolResult(runId, toolId),
      },
      on: { openFile: (path: string, line: number) => openFile(path, line), showInChat: (id: string) => void showToolInChat(id) },
    })
    return panels
  })
  const sidePanelOpenId = computed<string | null>(() =>
    resolveSidePanelId({
      narrow: bodyNarrow.value,
      overlay: sideOverlay.value,
      chosen: uiLayout.sidePanel,
      defaultWorkers: showWorkerPanel.value && anchorWorkerCount.value > 0,
      available: sidePanels.value,
    }),
  )
  function setSidePanel(id: string | null) {
    if (bodyNarrow.value) sideOverlay.value = id
    else uiLayout.setSidePanel(id)
  }

  // Keep the Messages panel's highlight on the prompt in view: on open, when the
  // prompt list changes, and once scrolling settles.
  watch(
    () => [sidePanelOpenId.value === 'messages', navTurns.value.length, turnScrollEl.value] as const,
    async ([open]) => {
      if (!open) return
      await nextTick()
      refreshActiveTurn()
    },
  )
  let turnScrollTimer: ReturnType<typeof setTimeout> | null = null
  function onTurnScrollSettle() {
    if (sidePanelOpenId.value !== 'messages') return
    if (turnScrollTimer) clearTimeout(turnScrollTimer)
    turnScrollTimer = setTimeout(() => {
      turnScrollTimer = null
      refreshActiveTurn()
    }, 150)
  }
  watch(turnScrollEl, (el, prev) => {
    prev?.removeEventListener('scroll', onTurnScrollSettle)
    el?.addEventListener('scroll', onTurnScrollSettle, { passive: true })
  }, { immediate: true })
  onBeforeUnmount(() => {
    turnScrollEl.value?.removeEventListener('scroll', onTurnScrollSettle)
    if (turnScrollTimer) clearTimeout(turnScrollTimer)
  })

  // Bash panel → "Show in chat": scroll the chat to that tool step and flash it.
  // A persisted run jumps directly to the tool record outside the loaded window.
  async function showToolInChat(toolId: string) {
    follow.onUserScrollUp() // jumping to a specific tool ends follow
    jumpGuard.allow()
    const find = () =>
      turnScrollEl.value?.querySelector<HTMLElement>(`[data-tool-id="${CSS.escape(toolId)}"]`) ?? null
    const runId = currentRunId.value
    let el = find()
    if (!el) {
      const offset = historyBashOffsets.get(toolId)
      if (offset !== undefined) {
        await jumpToHistoryOffset(offset)
        if (currentRunId.value !== runId) return
        await nextTick()
        if (currentRunId.value !== runId) return
        el = find()
      }
    }
    if (currentRunId.value !== runId) return
    if (!el) {
      toast.info(t('sidePanels.bash.notInChat'))
      return
    }
    const reduce = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches
    revealAndFlash(el, !!reduce)
  }

  return {
    sidePanels,
    sidePanelOpenId,
    setSidePanel,
  }
}
