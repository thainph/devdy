<script setup lang="ts">
// A disclosure body that opens and closes smoothly (grid-template-rows 0fr →
// 1fr, see `.motion-collapse` in chat-motion.css) — no height measuring, so it
// works for content of any size.
//
// The content is mounted only while open or closing: a closed tool card keeps
// no output DOM around (a run can hold hundreds). Open on first render shows at
// once, without animating. Without `animate` (a StreamLog without `motion`) it is a plain
// `v-if`: no wrapper elements, exactly the markup it replaces.
import { nextTick, onBeforeUnmount, ref, watch } from 'vue'
import { prefersReducedMotion } from '@/lib/windowActivity'

const props = defineProps<{
  open: boolean
  animate?: boolean
}>()

/** Content in the DOM (open, or closing). */
const mounted = ref(props.open)
/** The grid track is open (drives the transition). */
const expanded = ref(props.open)
let fallback: ReturnType<typeof setTimeout> | undefined
let frame = 0

// The closing transition ends on `transitionend`; the timer covers a missed
// one (reduced motion, a hidden window).
const CLOSE_FALLBACK_MS = 400

function finishClose() {
  clearTimeout(fallback)
  fallback = undefined
  if (!props.open) mounted.value = false
}

watch(() => props.open, async (open) => {
  clearTimeout(fallback)
  cancelAnimationFrame(frame)
  if (!props.animate || prefersReducedMotion()) {
    mounted.value = open
    expanded.value = open
    return
  }
  if (open) {
    mounted.value = true
    // Lay the content out closed first, so the open state transitions.
    await nextTick()
    frame = requestAnimationFrame(() => {
      frame = 0
      if (props.open) expanded.value = true
    })
  } else {
    expanded.value = false
    fallback = setTimeout(finishClose, CLOSE_FALLBACK_MS)
  }
})

function onTransitionEnd(e: TransitionEvent) {
  if (e.target === e.currentTarget && e.propertyName === 'grid-template-rows' && !props.open) finishClose()
}

onBeforeUnmount(() => {
  clearTimeout(fallback)
  cancelAnimationFrame(frame)
})
</script>

<template>
  <div
    v-if="animate && mounted"
    class="motion-collapse"
    :class="{ 'is-open': expanded }"
    @transitionend="onTransitionEnd"
  >
    <div class="motion-collapse__inner"><slot /></div>
  </div>
  <slot v-else-if="!animate && open" />
</template>
