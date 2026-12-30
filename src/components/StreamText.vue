<script setup lang="ts">
// One assistant text entry of StreamLog, owning its streaming reveal.
//
// Partial deltas land in bursts (a frame's flush can carry several), so while
// the entry streams its text is revealed a little every animation frame
// instead of in chunks, at the speed the text has been arriving (bursts a few
// hundred ms apart still read as steady typing), never trailing far behind
// (pacing: `@/lib/streamReveal`). A settled entry always renders in full.
//
// The reveal state lives HERE, per entry instance, not in StreamLog: a reveal
// then re-renders this one entry instead of StreamLog's whole v-for, and the
// state follows the entry's stable key — prepending history or switching runs
// never moves it onto another entry or re-types text that was already shown.
//
// Each reveal re-parses the WHOLE growing message with markdown-it and swaps
// its innerHTML. That costs ≈1.4 ms parse even at 25k chars, so a reveal runs
// every frame; only very long messages step at a coarser cadence. A delta alone
// never re-parses: `html` only depends on the revealed text while streaming,
// so the re-render a new `text` prop forces just reuses it. Nothing runs per
// frame once the text has caught up and the last fade is done.
//
// With `fade`, freshly revealed text fades in (~220 ms) and new markdown blocks
// fade in (~280 ms): after each swap the still-fading tail is wrapped in
// opacity spans (`@/lib/streamFade`), which merge back into plain text once
// faded — settled text never carries a span per token. Reduced motion shows
// the text at once, with no fade.
import { computed, onBeforeUnmount, onMounted, onUpdated, ref, shallowRef, watch } from 'vue'
import {
  blockOpacity, fadeSegments, liveChunks, newPace, nextReveal, noteArrival, trackGrowth, CHUNK_LIFE_MS,
  type FadeChunk,
} from '@/lib/streamReveal'
import { applyTextFade, clearTextFade, FADE_BLOCKS } from '@/lib/streamFade'
import { prefersReducedMotion } from '@/lib/windowActivity'

const props = defineProps<{
  text: string
  streaming: boolean
  renderText: (md: string, skipCache?: boolean) => string
  /**
   * Anything the slot's markup reads from the PARENT's scope (StreamLog's
   * `fileMatcher`, read by its `v-file-links` directive). The slot compiles as
   * stable, so only a prop change re-renders it — without this, file links in a
   * settled message would never appear once the project file list loads.
   */
  slotDeps?: unknown
  /** Fade freshly revealed text and blocks in (StreamLog's `motion`). */
  fade?: boolean
}>()

defineSlots<{
  default(props: { html: string; streaming: boolean }): unknown
}>()

const reduceMotion = prefersReducedMotion()
const hasRaf = typeof requestAnimationFrame === 'function'

const rootEl = ref<HTMLElement | null>(null)

// Text already there when the entry mounts (a remount, a run switched to
// mid-stream) shows at once; only what streams in afterwards is revealed.
let shown = props.text.length
const revealed = shallowRef(props.text)
let frameId = 0
/** When the previous reveal ran; 0 while caught up (the next burst starts fresh). */
let lastReveal = 0
/** How fast the text has been arriving (sets the reveal speed). */
let pace = newPace()
/** Text length the pace last saw. */
let arrivedLen = props.text.length

// Fade bookkeeping, in rendered-text offsets (see `@/lib/streamReveal`).
let chunks: FadeChunk[] = []
/** Block index (in FADE_BLOCKS order) → when it first appeared. */
const blockBorn = new Map<number, number>()
/** Rendered text length / block count at the last swap; -1 = no baseline. */
let textLen = -1
let blockCount = -1

const fading = () => !!props.fade && !reduceMotion && props.streaming

function schedule() {
  if (!frameId && hasRaf) frameId = requestAnimationFrame(frame)
}

function cancel() {
  if (frameId) cancelAnimationFrame(frameId)
  frameId = 0
}

function fadesActive(now: number): boolean {
  return blockBorn.size > 0 || chunks.some((c) => now - c.t < CHUNK_LIFE_MS)
}

function frame(now: number) {
  frameId = 0
  if (!props.streaming) return
  const len = props.text.length
  let swapped = false
  if (len > shown) {
    const r = nextReveal(shown, len, lastReveal, now, reduceMotion, pace)
    shown = r.shown
    pace.carry = r.carry
    if (revealed.value.length !== shown) {
      lastReveal = now
      revealed.value = props.text.slice(0, shown)
      swapped = true // the swap's onUpdated paints the fades
    }
  } else {
    lastReveal = 0
    pace.carry = 0
  }
  if (!swapped && fading()) paintFades(now)
  if (shown < props.text.length || (fading() && fadesActive(now))) schedule()
}

function markdownEl(): Element | null {
  return rootEl.value?.firstElementChild ?? null
}

/** Draw the fading tail and the fading blocks as they stand at `now`. */
function paintFades(now: number, blocks?: NodeListOf<HTMLElement>) {
  const el = rootEl.value
  if (!el) return
  chunks = liveChunks(chunks, now)
  applyTextFade(el, fadeSegments(chunks, textLen, now))
  if (!blockBorn.size) return
  const list = blocks ?? markdownEl()?.querySelectorAll<HTMLElement>(FADE_BLOCKS)
  for (const [i, born] of blockBorn) {
    const o = blockOpacity(born, now)
    const b = list?.[i]
    if (o === null) {
      blockBorn.delete(i)
      if (b) b.style.opacity = ''
    } else if (b) {
      b.style.opacity = o.toFixed(3)
    }
  }
}

/** Measure what the last swap added and start its fades. */
function afterSwap() {
  const el = rootEl.value
  if (!el || !fading()) return
  const now = performance.now()
  const len = el.textContent?.length ?? 0
  if (textLen >= 0) chunks = trackGrowth(chunks, textLen, len, now)
  textLen = len
  const blocks = markdownEl()?.querySelectorAll<HTMLElement>(FADE_BLOCKS)
  const count = blocks?.length ?? 0
  if (blockCount >= 0) {
    for (let i = blockCount; i < count; i++) blockBorn.set(i, now)
    for (const i of blockBorn.keys()) if (i >= count) blockBorn.delete(i)
  }
  blockCount = count
  paintFades(now, blocks)
  if (fadesActive(now)) schedule()
}

/** Drop every fade: the text is plain again (settled, or fading turned off). */
function clearFades() {
  chunks = []
  const el = rootEl.value
  if (el) {
    clearTextFade(el)
    if (blockBorn.size) {
      const list = markdownEl()?.querySelectorAll<HTMLElement>(FADE_BLOCKS)
      for (const i of blockBorn.keys()) { const b = list?.[i]; if (b) b.style.opacity = '' }
    }
  }
  blockBorn.clear()
  textLen = -1
  blockCount = -1
}

function baseline() {
  const el = rootEl.value
  if (!el || !fading()) return
  textLen = el.textContent?.length ?? 0
  blockCount = markdownEl()?.querySelectorAll(FADE_BLOCKS).length ?? 0
}

watch(() => props.text, (text) => {
  if (!props.streaming) return
  if (text.length > arrivedLen && hasRaf) pace = noteArrival(pace, text.length - arrivedLen, performance.now())
  arrivedLen = text.length
  if (text.length < shown) {
    shown = text.length
    revealed.value = text
  } else if (text.length > shown) {
    if (!hasRaf) {
      shown = text.length
      revealed.value = text
    } else {
      schedule()
    }
  }
})

// Settling: everything shows at once and the fades are dropped BEFORE the
// render, so the settled HTML (and the diagram / copy directives that run on
// it) never sees a fade span.
watch(() => props.streaming, (streaming) => {
  if (streaming) {
    baseline()
    return
  }
  cancel()
  lastReveal = 0
  pace = newPace()
  arrivedLen = props.text.length
  shown = props.text.length
  revealed.value = props.text
  clearFades()
})

onMounted(baseline)
onUpdated(afterSwap)

// `renderText`'s 2nd arg skips the markdown memo while streaming: the text
// grows every reveal, so each render is a new cache key that would never be
// read again and only evicts the finalized entries that DO get re-read on
// scroll. Called inside a computed, it also tracks the renderer's readiness,
// so text first shown before markdown-it loaded re-renders once it has.
const html = computed(() =>
  props.streaming ? props.renderText(revealed.value, true) : props.renderText(props.text),
)

onBeforeUnmount(cancel)
</script>

<template>
  <div ref="rootEl"><slot :html="html" :streaming="streaming" /></div>
</template>
