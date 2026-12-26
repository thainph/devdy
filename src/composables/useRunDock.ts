// Permission / question prompts are owned by the global PermissionWindowManager
// (usePermissionDecisions); while the main window is split, the run view docks
// its own run's request in place of the composer instead.
import { computed, nextTick, onActivated, onBeforeUnmount, onDeactivated, ref, watch, type Ref } from 'vue'
import { setDockedRun, usePermissionDecisions } from '@/composables/usePermissionDecisions'
import { useWorkspaceTabsStore } from '@/stores/workspaceTabs'
import { IS_SESSION_WINDOW } from '@/lib/windowMode'

export function useRunDock(deps: {
  currentRunId: Readonly<Ref<string | null>>
  /** The docked prompt (components/run/RunDock): only its `focus()` is used. */
  dockPromptRef: Readonly<Ref<{ focus: () => void } | null>>
}) {
  const { currentRunId, dockPromptRef } = deps
  // A session pop-out never docks (see RunView).
  const isSessionWindow = IS_SESSION_WINDOW
  const tabsStore = useWorkspaceTabsStore()

  // Permission / question prompts are owned by the global PermissionWindowManager
  // (the in-app card stack while the main window is in front, standalone windows
  // otherwise) and answered through usePermissionDecisions. One exception: while
  // the main window is split, the stack's bottom-right corner and a pop-out window
  // would both cover the other pane, so this view docks its own run's request in
  // place of the composer. The user can still pop it out into its window.
  const perms = usePermissionDecisions()
  // The ONE place that decides "split".
  const isSplit = computed(() => tabsStore.isSplit)
  // KeepAlive keeps a hidden RunView around while other tabs are on screen: only
  // the one in view may dock, or the request would vanish from the card stack.
  const viewActive = ref(true)
  onActivated(() => (viewActive.value = true))
  onDeactivated(() => (viewActive.value = false))
  const dockedRequest = computed(() => {
    if (isSessionWindow || !isSplit.value || !viewActive.value || perms.surface.value !== 'inline') return null
    const id = currentRunId.value
    const head = id ? perms.headOf(id) : null
    if (!id || !head || perms.poppedOut.value.has(head.request_id)) return null
    return { runId: id, request: head }
  })
  const dockToken = Symbol('runViewDock')
  watch(
    () => dockedRequest.value?.runId ?? null,
    (runId) => setDockedRun(dockToken, runId),
    { immediate: true },
  )
  onBeforeUnmount(() => setDockedRun(dockToken, null))

  // A docked prompt takes the keyboard only when the user wasn't typing: a request
  // arriving mid-sentence must not turn their next Enter into "allow".
  watch(
    () => dockedRequest.value?.request.request_id ?? null,
    (id, prev) => {
      if (!id || id === prev) return
      const el = document.activeElement as HTMLElement | null
      const typing = !!el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.isContentEditable)
      if (typing) return
      void nextTick(() => dockPromptRef.value?.focus())
    },
    { flush: 'pre' },
  )
  // The title-bar pill asking to focus this run's request.
  watch(perms.focusRequest, async (req) => {
    if (!req || req.runId !== dockedRequest.value?.runId) return
    await nextTick()
    dockPromptRef.value?.focus()
  })
  function onDockDecide(decision: 'allow' | 'deny', remember: boolean) {
    const d = dockedRequest.value
    if (d) void perms.decide(d.runId, d.request.request_id, decision, remember)
  }
  function onDockAnswer(answers: Record<string, string>) {
    const d = dockedRequest.value
    if (d) void perms.answerQuestion(d.runId, d.request.request_id, answers)
  }
  function popOutDocked() {
    const d = dockedRequest.value
    if (d) perms.popOut(d.runId)
  }

  return {
    perms,
    isSplit,
    viewActive,
    dockedRequest,
    onDockDecide,
    onDockAnswer,
    popOutDocked,
  }
}
