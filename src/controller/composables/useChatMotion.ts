/**
 * Whether the phone session view plays the chat motion (StreamLog `motion`,
 * the composer / permission sheet / Newest button effects in phone-motion.css):
 * on unless the user asked the OS for reduced motion, and following that
 * setting live.
 *
 * Off, the phone renders exactly as it did without motion (no folded step
 * groups, the plain running indicator, no transitions) — the e2e suite runs
 * under reduced motion and its zero-tolerance phone screenshots rely on it.
 *
 * Read synchronously at setup, so a StreamLog mounted under it starts with the
 * right mode (its first pass decides what is history and what is live).
 */
import { onUnmounted, ref, type Ref } from 'vue'

const QUERY = '(prefers-reduced-motion: reduce)'

export function useChatMotion(): Ref<boolean> {
  const mql = typeof window !== 'undefined' && typeof window.matchMedia === 'function' ? window.matchMedia(QUERY) : null
  const on = ref(!mql?.matches)
  if (!mql) return on
  const update = (): void => {
    on.value = !mql.matches
  }
  // Safari before 14 only has the deprecated addListener.
  if (typeof mql.addEventListener === 'function') mql.addEventListener('change', update)
  else mql.addListener?.(update)
  onUnmounted(() => {
    if (typeof mql.removeEventListener === 'function') mql.removeEventListener('change', update)
    else mql.removeListener?.(update)
  })
  return on
}
