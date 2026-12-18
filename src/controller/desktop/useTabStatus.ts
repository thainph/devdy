/**
 * Keeps the browser tab's title and favicon in step with the Host (desktop
 * layout only): "(3) Needs approval · devdy" with a red count on the icon while
 * prompts wait, a blue dot while sessions run, a greyed icon offline, the open
 * tab's name when idle. A prompt that arrives while the tab is hidden blinks
 * the title until the tab is shown again. Logic in lib/remoteDesktop/tabStatus.
 */
import { computed, onBeforeUnmount, ref, watch, type ComputedRef } from 'vue'
import { useI18n } from 'vue-i18n'
import { faviconBadge, hasNewIds, tabStatus, tabTitle, type FaviconBadge } from '@/lib/remoteDesktop/tabStatus'
import type { ShellSource } from './sources/shell'

const BLINK_MS = 1000
const ICON_SRC = '/pwa-icon-192.png'
const ICON_PX = 64

export function useTabStatus(
  source: ShellSource,
  /** Every waiting prompt's id (new ones start the blink). */
  pendingIds: ComputedRef<string[]>,
  /** The open tab's name, for the idle title. */
  label: ComputedRef<string | null>,
): void {
  const { t } = useI18n()
  const originalTitle = document.title

  const status = computed(() =>
    tabStatus({
      connection: source.connection.value.tone,
      pending: source.pendingTotal.value,
      pendingProjects: source.pendingProjects.value,
      running: source.runningCount.value,
      label: label.value,
    }),
  )

  // ── Blink: a new prompt while the tab is hidden ────────────────────────────
  const blinking = ref(false)
  const phase = ref(false)
  let timer: ReturnType<typeof setInterval> | null = null
  function stopBlink(): void {
    blinking.value = false
    phase.value = false
    if (timer) clearInterval(timer)
    timer = null
  }
  function startBlink(): void {
    if (timer) return
    blinking.value = true
    timer = setInterval(() => (phase.value = !phase.value), BLINK_MS)
  }
  let known = new Set(pendingIds.value)
  watch(pendingIds, (ids) => {
    if (document.hidden && hasNewIds(known, ids)) startBlink()
    if (!ids.length) stopBlink()
    known = new Set(ids)
  })
  const onVisibility = () => {
    if (!document.hidden) stopBlink()
  }
  document.addEventListener('visibilitychange', onVisibility)

  watch(
    [status, phase, () => t('remoteDesktop.tabTitle.idleBare')],
    () => {
      document.title = tabTitle(status.value, t, blinking.value && phase.value)
    },
    { immediate: true },
  )

  // ── Favicon ────────────────────────────────────────────────────────────────
  const link = document.createElement('link')
  link.rel = 'icon'
  link.type = 'image/png'
  document.head.appendChild(link)
  const icon = new Image()
  let iconReady = false
  const badge = computed(() => faviconBadge(status.value))
  function paint(b: FaviconBadge): void {
    if (!iconReady) return
    const c = document.createElement('canvas')
    c.width = c.height = ICON_PX
    const ctx = c.getContext('2d')
    if (!ctx) return
    if (b.tone === 'off') {
      ctx.filter = 'grayscale(1)'
      ctx.globalAlpha = 0.55
    }
    ctx.drawImage(icon, 0, 0, ICON_PX, ICON_PX)
    ctx.filter = 'none'
    ctx.globalAlpha = 1
    if (b.tone === 'red') {
      const r = b.text.length > 1 ? 22 : 20
      dot(ctx, ICON_PX - r, r, r, '#e5484d')
      ctx.fillStyle = '#fff'
      ctx.font = `700 ${b.text.length > 1 ? 24 : 30}px system-ui, -apple-system, sans-serif`
      ctx.textAlign = 'center'
      ctx.textBaseline = 'middle'
      ctx.fillText(b.text, ICON_PX - r, r + 2)
    } else if (b.tone === 'blue') {
      dot(ctx, ICON_PX - 14, 14, 14, '#3b82f6')
    }
    link.href = c.toDataURL('image/png')
  }
  icon.onload = () => {
    iconReady = true
    paint(badge.value)
  }
  icon.src = ICON_SRC
  watch(badge, paint)

  onBeforeUnmount(() => {
    stopBlink()
    document.removeEventListener('visibilitychange', onVisibility)
    link.remove()
    document.title = originalTitle
  })
}

/** A filled badge circle with a white ring so it reads on any tab colour. */
function dot(ctx: CanvasRenderingContext2D, x: number, y: number, r: number, fill: string): void {
  ctx.beginPath()
  ctx.arc(x, y, r, 0, Math.PI * 2)
  ctx.fillStyle = '#fff'
  ctx.fill()
  ctx.beginPath()
  ctx.arc(x, y, r - 4, 0, Math.PI * 2)
  ctx.fillStyle = fill
  ctx.fill()
}
