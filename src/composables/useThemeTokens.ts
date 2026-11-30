// Theme tokens resolved to concrete colors, for canvas-drawn UI (Chart.js) that
// can't use `hsl(var(--token))`. Reading a token inside a computed tracks the
// appearance: a switch of Light / Dark, palette or system accent (class,
// `data-theme` or inline style on <html>) recomputes it.

import { onBeforeUnmount, onMounted, ref } from 'vue'
import { hslTokenToRgba } from '@/lib/themeCache'

export function useThemeTokens() {
  const version = ref(0)
  let observer: MutationObserver | null = null

  onMounted(() => {
    observer = new MutationObserver(() => version.value++)
    observer.observe(document.documentElement, { attributes: true, attributeFilter: ['class', 'data-theme', 'style'] })
  })
  onBeforeUnmount(() => observer?.disconnect())

  /** `rgba(...)` of a token such as `--primary`, at the given alpha. */
  function rgba(name: string, alpha = 1): string {
    void version.value
    return hslTokenToRgba(getComputedStyle(document.documentElement).getPropertyValue(name), alpha)
  }

  return { rgba }
}
