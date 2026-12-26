// RunView's own width and its left (History / Files) column: RunView can sit
// in the left half of a split, so it adapts to its OWN width (not the
// window's), and the History column docks, hides (⌘B) or floats over the chat.
import { computed, onBeforeUnmount, onMounted, ref, watch, type Ref } from 'vue'
import { provideListPane, useListPaneSidebar } from '@/composables/useListPane'
import { IS_SESSION_WINDOW } from '@/lib/windowMode'

export function useRunPaneLayout(rootEl: Ref<HTMLElement | null>, leftPanelEl: Ref<HTMLElement | null>) {
  // A standalone session pop-out never shows the History column (see RunView).
  const isSessionWindow = IS_SESSION_WINDOW
  // RunView can sit in the left half of a split, so it adapts to its OWN width (not
  // the window's). The header collapses through CSS container queries; the body
  // needs the width in JS: below NARROW_BODY_PX the History column stops taking
  // room and floats over the conversation instead (and the conductor worker panel
  // floats too), so nothing ever scrolls sideways.
  const NARROW_BODY_PX = 640
  const rootWidth = ref(0)
  let rootRO: ResizeObserver | null = null
  onMounted(() => {
    if (!rootEl.value || typeof ResizeObserver === 'undefined') return
    rootRO = new ResizeObserver(([entry]) => {
      rootWidth.value = Math.round(entry.contentRect.width)
    })
    rootRO.observe(rootEl.value)
  })
  onBeforeUnmount(() => rootRO?.disconnect())
  const bodyNarrow = computed(() => rootWidth.value > 0 && rootWidth.value < NARROW_BODY_PX)

  // History while narrow: an overlay opened by the toggle in the conversation
  // header, independent of the user's remembered hide (⌘B) choice.
  const historyOverlay = ref(false)

  // The left column (History / Files) hides per screen (⌘B) and with Focus (⌘.).
  // While the body is narrow the pane is `narrow`: ⌘B then peeks — opening the
  // History overlay above — and never saves a hide choice nothing on screen shows.
  const runPane = provideListPane('run', {
    narrow: bodyNarrow,
    peekNarrow: () => {
      historyOverlay.value = !historyOverlay.value
    },
  })
  const leftPanel = useListPaneSidebar(leftPanelEl, runPane)
  watch(bodyNarrow, () => {
    historyOverlay.value = false
    runPane.closePeek()
  })
  const historyVisible = computed(() =>
    !isSessionWindow && (bodyNarrow.value ? historyOverlay.value : leftPanel.shown.value),
  )
  const historyFloating = computed(() => bodyNarrow.value || leftPanel.floating.value)
  /** The History column isn't docked beside the chat (narrow, or hidden by the user). */
  const historyUndocked = computed(() => !isSessionWindow && (bodyNarrow.value || runPane.hidden.value))
  const historyToggleOpen = computed(() => (bodyNarrow.value ? historyOverlay.value : runPane.peeking.value))
  function toggleHistory() {
    if (bodyNarrow.value) historyOverlay.value = !historyOverlay.value
    else runPane.togglePeek()
  }
  function onHistoryOverlayPointerDown(e: PointerEvent) {
    const target = e.target as Node | null
    // Menus / dialogs opened from the list (teleported) and the toggle itself stay.
    if (target instanceof Element && target.closest('[role="dialog"], [role="menu"], .ui-menu-item, .ui-popover, [data-list-peek]')) return
    if (leftPanelEl.value && target && !leftPanelEl.value.contains(target)) historyOverlay.value = false
  }
  function onHistoryOverlayKeyDown(e: KeyboardEvent) {
    if (e.key !== 'Escape') return
    e.stopPropagation()
    historyOverlay.value = false
  }
  const historyOverlayOpen = computed(() => bodyNarrow.value && historyOverlay.value)
  watch(historyOverlayOpen, (on) => {
    if (on) {
      document.addEventListener('pointerdown', onHistoryOverlayPointerDown, true)
      document.addEventListener('keydown', onHistoryOverlayKeyDown, true)
    } else {
      document.removeEventListener('pointerdown', onHistoryOverlayPointerDown, true)
      document.removeEventListener('keydown', onHistoryOverlayKeyDown, true)
    }
  })
  onBeforeUnmount(() => {
    document.removeEventListener('pointerdown', onHistoryOverlayPointerDown, true)
    document.removeEventListener('keydown', onHistoryOverlayKeyDown, true)
  })

  return {
    bodyNarrow,
    historyOverlay,
    runPane,
    leftPanel,
    historyVisible,
    historyFloating,
    historyUndocked,
    historyToggleOpen,
    toggleHistory,
  }
}
