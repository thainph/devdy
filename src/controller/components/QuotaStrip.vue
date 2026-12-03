<script setup lang="ts">
/**
 * P2: the quota on the session's status line — one item per account (two
 * letters + its 5-hour %, the % coloured by tone), the run's account first
 * with a primary tint. A tap opens the quota sheet (full names there). When
 * the line is short of room it scrolls sideways, its right edge fading out
 * while there is more to see. The scroller is a plain box around the button,
 * and a swipe that scrolled it does not open the sheet.
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { endedSwipe, quotaStrip, type QuotaAccountView } from '@/lib/controllerQuota'
import { TONE_TEXT } from './quotaFormat'
import { STATUS_CHIP, STATUS_CHIP_NEUTRAL } from './statusChip'

const props = defineProps<{ accounts: QuotaAccountView[] }>()
const emit = defineEmits<{ click: [] }>()

const { t } = useI18n()

const items = computed(() => quotaStrip(props.accounts))
const label = computed(() =>
  t('controller.quota.strip', { list: items.value.map((i) => `${i.label} ${i.percent}%`).join(', ') }),
)

// Fade the right edge while part of the strip is out of view.
const el = ref<HTMLElement | null>(null)
const clipped = ref(false)
function measure(): void {
  const e = el.value
  clipped.value = !!e && e.scrollLeft + e.clientWidth < e.scrollWidth - 1
}
let ro: ResizeObserver | null = null
onMounted(() => {
  measure()
  if (typeof ResizeObserver !== 'undefined' && el.value) {
    ro = new ResizeObserver(measure)
    ro.observe(el.value)
  }
})
onBeforeUnmount(() => ro?.disconnect())
watch(items, () => void nextTick(measure))

// Where the pointer went down, to tell a tap from a swipe on the strip.
let down: { x: number; scroll: number } | null = null
function onPointerDown(e: PointerEvent): void {
  down = { x: e.clientX, scroll: el.value?.scrollLeft ?? 0 }
}
function onClick(e: MouseEvent): void {
  const start = down
  down = null
  // A keyboard click has no pointer down (and detail 0): always a tap.
  if (start && e.detail > 0 && endedSwipe(e.clientX - start.x, (el.value?.scrollLeft ?? 0) - start.scroll)) return
  emit('click')
}
</script>

<template>
  <!-- The outer box takes the taps (its padding gives the strip a 44px-tall
       target, which the scroller's overflow would otherwise clip); the inner
       box scrolls. -->
  <div
    v-if="items.length"
    class="-my-2.5 flex min-w-0 shrink cursor-pointer py-2.5"
    @pointerdown="onPointerDown"
    @click="onClick"
  >
    <div
      ref="el"
      :class="[
        STATUS_CHIP,
        STATUS_CHIP_NEUTRAL,
        'min-w-0 shrink! gap-0 overflow-x-auto px-0 before:hidden [scrollbar-width:none] [&::-webkit-scrollbar]:hidden',
        clipped && 'quota-strip-fade',
      ]"
      @scroll.passive="measure"
    >
      <button
        type="button"
        class="flex h-full shrink-0 cursor-pointer items-center px-[3px]"
        :aria-label="label"
        :title="label"
        aria-haspopup="dialog"
      >
        <span
          v-for="i in items"
          :key="i.key"
          class="inline-flex h-[18px] shrink-0 items-baseline gap-0.5 rounded-full px-1 leading-[18px]"
          :class="i.active && 'bg-primary/15'"
        >
          <small class="text-[9.5px] font-semibold tracking-wide" :class="i.active ? 'text-primary' : 'text-muted-foreground'">
            {{ i.abbr }}
          </small>
          <b class="font-semibold tabular-nums" :class="TONE_TEXT[i.tone]">{{ i.percent }}<i class="not-italic text-[9.5px] opacity-75">%</i></b>
        </span>
      </button>
    </div>
  </div>
</template>

<style scoped>
.quota-strip-fade {
  -webkit-mask-image: linear-gradient(to right, #000 calc(100% - 18px), transparent);
  mask-image: linear-gradient(to right, #000 calc(100% - 18px), transparent);
}
</style>
