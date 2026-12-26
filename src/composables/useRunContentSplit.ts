// The session screen's Content | AI Result split: issue / PR runs can pull the
// fetched Content in as a left column (header toggle), resized by dragging the
// handle between the two. Sessions have no issue / PR content.
import { computed, onUnmounted, ref, type Ref } from 'vue'
import { useUILayoutStore } from '@/stores/uiLayout'

export function useRunContentSplit(deps: {
  splitContainerEl: Readonly<Ref<HTMLElement | null>>
  currentIsSession: Readonly<Ref<boolean>>
}) {
  const { splitContainerEl, currentIsSession } = deps
  const uiLayout = useUILayoutStore()

  // Split-pane state: percentage of the left (Content) column.
  const leftWidthPct = ref(50)
  const isResizing = ref(false)


  // Panel visibility: the AI Result column is always on — issue/PR runs can pull
  // the fetched Content in as a left split column via the header toggle. Sessions
  // have no issue/PR content, so Content is never available for them.
  const showContent = ref(false)
  const canToggleContent = computed(() => !uiLayout.focusMode && !currentIsSession.value)
  const contentVisible = computed(() => canToggleContent.value && showContent.value)
  const showResizeHandle = computed(() => contentVisible.value)
  const contentWidth = computed(() => (showResizeHandle.value ? leftWidthPct.value + '%' : '100%'))
  const resultWidth = computed(() => (showResizeHandle.value ? 100 - leftWidthPct.value + '%' : '100%'))

  function startResize(e: MouseEvent) {
    e.preventDefault()
    isResizing.value = true
    document.body.style.cursor = 'col-resize'
    document.body.style.userSelect = 'none'
    window.addEventListener('mousemove', onResize)
    window.addEventListener('mouseup', stopResize)
  }

  function onResize(e: MouseEvent) {
    if (!splitContainerEl.value) return
    const rect = splitContainerEl.value.getBoundingClientRect()
    const pct = ((e.clientX - rect.left) / rect.width) * 100
    leftWidthPct.value = Math.max(20, Math.min(80, pct))
  }

  function stopResize() {
    isResizing.value = false
    document.body.style.cursor = ''
    document.body.style.userSelect = ''
    window.removeEventListener('mousemove', onResize)
    window.removeEventListener('mouseup', stopResize)
  }

  onUnmounted(() => {
    if (isResizing.value) stopResize()
  })

  return {
    isResizing,
    showContent,
    canToggleContent,
    contentVisible,
    showResizeHandle,
    contentWidth,
    resultWidth,
    startResize,
  }
}
