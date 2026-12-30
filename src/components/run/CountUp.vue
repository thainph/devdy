<script setup lang="ts">
// A number that counts up from 0 when it first appears (`animate`), e.g. the
// +/− line counts of a diff that streamed in live. Static otherwise, and under
// reduced motion. Owns its own frame loop: a tick re-renders this text only.
import { onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { prefersReducedMotion } from '@/lib/windowActivity'

const props = defineProps<{
  value: number
  animate?: boolean
  /** Count-up length (ms). */
  duration?: number
}>()

const shown = ref(props.animate ? 0 : props.value)
let frame = 0

function stop() {
  if (frame) cancelAnimationFrame(frame)
  frame = 0
}

function run() {
  stop()
  const to = props.value
  const dur = props.duration ?? 600
  const t0 = performance.now()
  const tick = (now: number) => {
    const p = Math.min(1, (now - t0) / dur)
    // Ease out: fast start, settling on the value.
    shown.value = Math.round(to * (1 - Math.pow(1 - p, 3)))
    frame = p < 1 ? requestAnimationFrame(tick) : 0
  }
  frame = requestAnimationFrame(tick)
}

onMounted(() => {
  if (!props.animate || prefersReducedMotion() || typeof requestAnimationFrame !== 'function') {
    shown.value = props.value
    return
  }
  run()
})

watch(() => props.value, (v) => {
  stop()
  shown.value = v
})

onBeforeUnmount(stop)
</script>

<template>
  <span class="tabular-nums">{{ shown }}</span>
</template>
