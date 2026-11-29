<script setup lang="ts">
// One assistant text entry of StreamLog, owning its typewriter reveal.
//
// Partial deltas land in bursts (a frame's flush can carry several), so while
// the entry streams its text is revealed at an adaptive pace instead of in
// chunks: each tick shows a share of what is still hidden, so it never trails
// far behind. A settled entry always renders in full.
//
// The reveal state lives HERE, per entry instance, not in StreamLog: a tick then
// re-renders this one entry instead of StreamLog's whole v-for, and the state
// follows the entry's stable key — prepending history or switching runs never
// moves it onto another entry or re-types text that was already shown.
//
// Each reveal re-parses the WHOLE growing message with markdown-it and swaps
// its innerHTML, so ticks are throttled (~12 Hz, slower still for very long
// messages) rather than run every frame. A delta alone never re-parses: `html`
// only depends on the revealed text while streaming, so the re-render a new
// `text` prop forces just reuses it.
import { computed, onBeforeUnmount, shallowRef, watch } from 'vue'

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
}>()

defineSlots<{
  default(props: { html: string; streaming: boolean }): unknown
}>()

const REVEAL_MS = 80
const REVEAL_MAX_MS = 250
function revealInterval(len: number): number {
  // +1ms per 200 chars: a 20k-char message re-renders ~5×/s instead of 12×.
  return Math.min(REVEAL_MAX_MS, REVEAL_MS + Math.floor(len / 200))
}
const reduceMotion = typeof window !== 'undefined'
  && window.matchMedia?.('(prefers-reduced-motion: reduce)').matches

// Text already there when the entry mounts (a remount, a run switched to
// mid-stream) shows at once; only what streams in afterwards is typed.
let shown = props.text.length
const revealed = shallowRef(props.text)
let revealTimer: ReturnType<typeof setTimeout> | undefined

function revealTick() {
  revealTimer = undefined
  if (!props.streaming) return
  const len = props.text.length
  const hidden = len - shown
  if (hidden <= 0) return
  // Half of what's hidden per tick ≈ the old 1/8-per-frame pace at 60 Hz.
  // Reduced motion reveals everything at once, but on the same throttle.
  shown = Math.min(len, shown + (reduceMotion ? hidden : Math.max(8, Math.ceil(hidden / 2))))
  revealed.value = props.text.slice(0, shown)
  if (shown < len) revealTimer = setTimeout(revealTick, revealInterval(len))
}

watch(() => props.text, (text) => {
  if (!props.streaming) return
  if (text.length < shown) {
    shown = text.length
    revealed.value = text
  } else if (revealTimer === undefined) {
    revealTimer = setTimeout(revealTick, revealInterval(text.length))
  }
})

watch(() => props.streaming, (streaming) => {
  if (streaming) return
  clearTimeout(revealTimer)
  revealTimer = undefined
  shown = props.text.length
  revealed.value = props.text
})

// `renderText`'s 2nd arg skips the markdown memo while streaming: the text
// grows every tick, so each render is a new cache key that would never be read
// again and only evicts the finalized entries that DO get re-read on scroll.
// Called inside a computed, it also tracks the renderer's readiness, so text
// first shown before markdown-it loaded re-renders once it has.
const html = computed(() =>
  props.streaming ? props.renderText(revealed.value, true) : props.renderText(props.text),
)

onBeforeUnmount(() => clearTimeout(revealTimer))
</script>

<template>
  <div><slot :html="html" :streaming="streaming" /></div>
</template>
