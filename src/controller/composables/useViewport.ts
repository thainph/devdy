/**
 * Keeps the app's visible height in sync with `window.visualViewport` so the
 * composer stays above the iOS soft keyboard and the pinned-to-bottom scroll
 * tracks the VISIBLE area, not the full layout viewport.
 *
 * Usage: bind `height` to the root shell's `min-height` / `height` style so the
 * layout adapts when the keyboard appears (the visual viewport shrinks) without
 * relying on `dvh` alone (older iOS WebKit does not fully honour it on resize).
 */
import { computed, onMounted, onUnmounted, ref } from 'vue'

export function useViewport() {
  const height = ref<number | null>(null)
  const offsetTop = ref(0)

  function update(): void {
    const vv = window.visualViewport
    if (!vv) return
    height.value = vv.height
    offsetTop.value = vv.offsetTop
  }

  onMounted(() => {
    if (!window.visualViewport) return
    update()
    window.visualViewport.addEventListener('resize', update)
    window.visualViewport.addEventListener('scroll', update)
  })

  onUnmounted(() => {
    window.visualViewport?.removeEventListener('resize', update)
    window.visualViewport?.removeEventListener('scroll', update)
  })

  return { height, offsetTop }
}

/**
 * The root style of a full-height screen with text fields (editors): its height
 * follows the visual viewport, like SessionView's shell, so the header (and its
 * Save) stays above the iOS soft keyboard; `100dvh` where there is none.
 */
export function useViewportShellStyle() {
  const { height, offsetTop } = useViewport()
  return computed(() =>
    height.value
      ? { height: `${height.value}px`, top: offsetTop.value ? `${offsetTop.value}px` : undefined }
      : { height: '100dvh' },
  )
}
