import { ref, computed, watch } from 'vue'

export function useZoomPan() {
const ZOOM_MIN = 0.1
const ZOOM_MAX = 8
const zoom = ref(1)
const panX = ref(0)
const panY = ref(0)
const panning = ref(false)
let panStartX = 0
let panStartY = 0
let panOriginX = 0
let panOriginY = 0

// Zoom resizes the <img> layout box (fit size × zoom) instead of using CSS
// scale(): scale() stretches the bitmap rasterized at fit size (blurry when
// zoomed, SVGs never re-rasterize), while a real box makes the browser resample
// from the source at every level. No permanent transform / will-change either:
// a GPU layer makes WebKit downsample large images with low quality, so the
// fit-to-view preview looks blurry. Pan uses translate only while non-zero.
const IMAGE_PAD = 16 // matches the container's p-4
const imageBoxEl = ref<HTMLElement | null>(null)
const imageNatural = ref<{ w: number; h: number } | null>(null)
const imageBoxWidth = ref(0)
const viewportHeight = ref(window.innerHeight)

// Largest size that fits the box without upscaling (like max-w/max-h-full).
const imageFit = computed(() => {
  const n = imageNatural.value
  if (!n || !imageBoxWidth.value) return null
  const availW = Math.max(1, imageBoxWidth.value - IMAGE_PAD * 2)
  const availH = Math.max(1, viewportHeight.value * 0.85 - IMAGE_PAD * 2)
  const s = Math.min(1, availW / n.w, availH / n.h)
  return { w: n.w * s, h: n.h * s }
})

// The box keeps its fit height while zoomed so the page layout doesn't jump.
const imageBoxStyle = computed(() =>
  imageFit.value ? { height: `${Math.max(200, imageFit.value.h + IMAGE_PAD * 2)}px` } : {},
)

const imageTransform = computed(() => {
  const fit = imageFit.value
  const panned = panX.value !== 0 || panY.value !== 0
  return {
    // Until the natural size is known, fall back to CSS fit.
    ...(fit
      ? { width: `${fit.w * zoom.value}px`, height: `${fit.h * zoom.value}px`, maxWidth: 'none', maxHeight: 'none' }
      : { maxWidth: '100%', maxHeight: '100%' }),
    transform: panned ? `translate(${panX.value}px, ${panY.value}px)` : 'none',
    willChange: panning.value ? 'transform' : 'auto',
    cursor: zoom.value > 1 ? (panning.value ? 'grabbing' : 'grab') : 'default',
  }
})

function onImageLoad(e: Event) {
  const img = e.target as HTMLImageElement
  // SVGs without intrinsic size report 0 — keep the CSS fit fallback for them.
  imageNatural.value = img.naturalWidth && img.naturalHeight
    ? { w: img.naturalWidth, h: img.naturalHeight }
    : null
}

let imageBoxObserver: ResizeObserver | null = null
watch(imageBoxEl, (el) => {
  imageBoxObserver?.disconnect()
  imageBoxObserver = null
  if (!el) return
  imageBoxWidth.value = el.clientWidth
  imageBoxObserver = new ResizeObserver(() => { imageBoxWidth.value = el.clientWidth })
  imageBoxObserver.observe(el)
})
function onWindowResize() { viewportHeight.value = window.innerHeight }

function resetZoom() {
  zoom.value = 1
  panX.value = 0
  panY.value = 0
}

function clampZoom(v: number): number {
  return Math.min(ZOOM_MAX, Math.max(ZOOM_MIN, v))
}

function setZoom(next: number) {
  const z = clampZoom(next)
  if (z === zoom.value) return
  // Recenter pan when zooming back to fit so the image doesn't drift off-screen.
  if (z <= 1) { panX.value = 0; panY.value = 0 }
  zoom.value = z
}

function zoomIn() { setZoom(zoom.value * 1.25) }
function zoomOut() { setZoom(zoom.value / 1.25) }

// Zoom keeping the image point under (clientX, clientY) fixed on screen. The
// image is centred in its box, offset by the pan.
function zoomAt(next: number, clientX: number, clientY: number) {
  const box = imageBoxEl.value
  const prev = zoom.value
  setZoom(next)
  if (!box || zoom.value === prev || zoom.value <= 1) return
  const r = box.getBoundingClientRect()
  const px = clientX - (r.left + r.width / 2)
  const py = clientY - (r.top + r.height / 2)
  const k = zoom.value / prev
  panX.value = px - (px - panX.value) * k
  panY.value = py - (py - panY.value) * k
}

function onImageWheel(e: WheelEvent) {
  if (!(e.ctrlKey || e.metaKey)) return
  e.preventDefault()
  zoomAt(zoom.value * (e.deltaY < 0 ? 1.1 : 1 / 1.1), e.clientX, e.clientY)
}

function onImageDblClick(e: MouseEvent) {
  if (zoom.value > 1) resetZoom()
  else zoomAt(2, e.clientX, e.clientY)
}

function onPanStart(e: PointerEvent) {
  if (zoom.value <= 1 || e.button !== 0) return
  e.preventDefault()
  panning.value = true
  panStartX = e.clientX
  panStartY = e.clientY
  panOriginX = panX.value
  panOriginY = panY.value
  ;(e.currentTarget as HTMLElement).setPointerCapture?.(e.pointerId)
}

function onPanMove(e: PointerEvent) {
  if (!panning.value) return
  panX.value = panOriginX + (e.clientX - panStartX)
  panY.value = panOriginY + (e.clientY - panStartY)
}

function onPanEnd(e: PointerEvent) {
  if (!panning.value) return
  panning.value = false
  ;(e.currentTarget as HTMLElement).releasePointerCapture?.(e.pointerId)
}


return { ZOOM_MIN, ZOOM_MAX, zoom, panning, imageNatural, imageBoxEl, imageBoxStyle, imageTransform, onImageLoad, onWindowResize, onImageWheel, onImageDblClick, onPanStart, onPanMove, onPanEnd, resetZoom, zoomIn, zoomOut, disconnect: () => imageBoxObserver?.disconnect() }
}
