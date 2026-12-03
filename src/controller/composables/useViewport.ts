/**
 * Keeps the app's visible height in sync with `window.visualViewport` so the
 * composer stays above the iOS soft keyboard and the pinned-to-bottom scroll
 * tracks the VISIBLE area, not the full layout viewport.
 *
 * Usage: bind `height` to the root shell's `min-height` / `height` style so the
 * layout adapts when the keyboard appears (the visual viewport shrinks) without
 * relying on `dvh` alone (older iOS WebKit does not fully honour it on resize).
 */
import { onMounted, onUnmounted, ref } from 'vue'
import { isKeyboardOpen } from '@/lib/controllerComposer'

export function useViewport() {
  const height = ref<number | null>(null)
  const offsetTop = ref(0)
  /** The soft keyboard is up (the visible area is well below the layout one). */
  const keyboardOpen = ref(false)

  function update(): void {
    const vv = window.visualViewport
    if (!vv) return
    height.value = vv.height
    offsetTop.value = vv.offsetTop
    keyboardOpen.value = isKeyboardOpen(window.innerHeight, vv.height)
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

  return { height, offsetTop, keyboardOpen }
}
