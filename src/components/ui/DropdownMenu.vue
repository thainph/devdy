<script setup lang="ts">
// Lightweight, on-brand dropdown. Provide the trigger via #trigger slot and
// menu items (DropdownItem) in the default slot. Closes on outside click,
// Escape, or after an item is clicked (unless `keepOpen`). Emits `update:open` so callers can keep
// the trigger visible while open.
//
// The panel is teleported to <body> and positioned `fixed` against the trigger,
// so a scroll container (`overflow-auto`) or a clipping rail around the trigger
// can't cut it off. It opens below the trigger, flips above when its MEASURED
// height doesn't fit below, and is clamped to the viewport either way — a tall
// menu (e.g. a PR session's actions) stays fully visible. It is re-placed when
// its size changes while open, staying on the side it opened on.
//
// Keyboard (WAI-ARIA menu button): the trigger gets aria-haspopup/aria-expanded;
// Enter/Space/↓ open it and focus the first item, ↑/↓/Home/End move, Escape
// closes and hands focus back to the trigger, Tab closes.
import { ref, nextTick, onBeforeUnmount, onMounted, onUpdated, watch } from 'vue'
import { focusMenuEdge, onMenuArrowKeys } from '@/composables/useMenuKeyboard'

const props = withDefaults(
  defineProps<{
    align?: 'left' | 'right'
    /** Stay open after a click inside (a filter menu toggling several options). */
    keepOpen?: boolean
  }>(),
  { align: 'right', keepOpen: false },
)
const emit = defineEmits<{ (e: 'update:open', open: boolean): void }>()

const GAP = 6
const EDGE_MARGIN = 8

const open = ref(false)
const root = ref<HTMLElement | null>(null)
const triggerWrap = ref<HTMLElement | null>(null)
const panel = ref<HTMLElement | null>(null)
const pos = ref({ x: 0, y: 0 })
/** Side chosen for this opening; null until first measured. */
let side: 'below' | 'above' | null = null

async function place() {
  const anchor = root.value?.getBoundingClientRect()
  if (!anchor) return
  // First paint below the trigger (hidden by the transition's opacity), then
  // correct from the panel's real size.
  pos.value = { x: anchor.left, y: anchor.bottom + GAP }
  await nextTick()
  const el = panel.value
  if (!el) return
  const { width, height } = el.getBoundingClientRect()
  const vw = window.innerWidth
  const vh = window.innerHeight
  let x = props.align === 'right' ? anchor.right - width : anchor.left
  x = Math.max(EDGE_MARGIN, Math.min(x, vw - width - EDGE_MARGIN))
  const below = anchor.bottom + GAP
  const above = anchor.top - GAP - height
  const fitsBelow = below + height <= vh - EDGE_MARGIN
  const fitsAbove = above >= EDGE_MARGIN
  // Keep the side picked when the menu opened while it still fits, so a panel
  // that resizes (async rows, a search narrowing the list) doesn't jump across
  // the trigger. Otherwise: below if it fits, else above if it fits, else
  // whichever side has more room.
  if (side === null || (side === 'below' ? !fitsBelow : !fitsAbove)) {
    side = fitsBelow ? 'below' : fitsAbove || anchor.top > vh - anchor.bottom ? 'above' : 'below'
  }
  // `above` is recomputed from the current height, so the panel grows upward
  // away from the trigger instead of down over it.
  let y = side === 'below' ? below : above
  y = Math.max(EDGE_MARGIN, Math.min(y, vh - height - EDGE_MARGIN))
  pos.value = { x, y }
}

function triggerEl(): HTMLElement | null {
  const el = triggerWrap.value?.firstElementChild
  return el instanceof HTMLElement ? el : null
}
// The trigger is slotted, so its menu-button ARIA is stamped onto it here.
function syncTriggerAria() {
  const el = triggerEl()
  if (!el) return
  if (!el.hasAttribute('aria-haspopup')) el.setAttribute('aria-haspopup', 'menu')
  el.setAttribute('aria-expanded', String(open.value))
}
onMounted(syncTriggerAria)
onUpdated(syncTriggerAria)

/** `focusEdge`: move focus to the first / last item once the menu is placed. */
function setOpen(v: boolean, focusEdge?: 'first' | 'last') {
  if (open.value === v) return
  // Closing with focus inside the panel (Escape, an item click): give it back
  // to the trigger instead of dropping it on <body>.
  if (!v && panel.value?.contains(document.activeElement)) triggerEl()?.focus()
  open.value = v
  syncTriggerAria()
  bind(v)
  emit('update:open', v)
  if (v) {
    side = null
    place().then(() => {
      if (focusEdge) focusMenuEdge(panel.value, focusEdge)
    })
  }
}
function toggle(e: MouseEvent) {
  // A disabled Button has pointer-events-none, so its click lands on this
  // wrapper — don't open the menu for a disabled trigger.
  if ((e.currentTarget as HTMLElement).querySelector(':scope > :disabled')) return
  // detail === 0: activated from the keyboard (Enter / Space) — move into the menu.
  setOpen(!open.value, e.detail === 0 ? 'first' : undefined)
}
function onTriggerKeydown(e: KeyboardEvent) {
  if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return
  if ((e.currentTarget as HTMLElement).querySelector(':scope > :disabled')) return
  e.preventDefault()
  const edge = e.key === 'ArrowDown' ? 'first' : 'last'
  if (open.value) focusMenuEdge(panel.value, edge)
  else setOpen(true, edge)
}
function close() { setOpen(false) }

function inside(t: EventTarget | null) {
  return t instanceof Node && (!!root.value?.contains(t) || !!panel.value?.contains(t))
}
function onDoc(e: Event) {
  if (!inside(e.target)) close()
}
function onKey(e: Event) {
  const key = (e as KeyboardEvent).key
  if (key === 'Escape') {
    // Don't let the dialog this menu sits in close too.
    e.stopPropagation()
    e.preventDefault()
    triggerEl()?.focus()
    close()
  } else if (key === 'Tab' && !props.keepOpen && panel.value?.contains(document.activeElement)) {
    close()
  }
}
// Follow the trigger when something around it scrolls (a live run's stream
// auto-scrolls) or the window resizes, rather than closing under the user.
let rafId = 0
function reposition(e?: Event) {
  if (e && inside(e.target)) return // scrolling the menu's own list
  if (rafId) return
  rafId = requestAnimationFrame(() => {
    rafId = 0
    if (open.value) place()
  })
}

// The panel can change size while open (rows loaded after opening, a search
// or filter narrowing the list): re-place it, or it stays where its first,
// smaller size put it and runs over the trigger / off-screen.
let resizeObserver: ResizeObserver | null = null
watch(panel, (el) => {
  resizeObserver?.disconnect()
  resizeObserver = null
  if (!el || typeof ResizeObserver === 'undefined') return
  resizeObserver = new ResizeObserver(() => reposition())
  resizeObserver.observe(el)
})

function bind(on: boolean) {
  const m = on ? 'addEventListener' : 'removeEventListener'
  document[m]('mousedown', onDoc)
  document[m]('keydown', onKey)
  document[m]('scroll', reposition, true)
  window[m]('resize', reposition)
}
onBeforeUnmount(() => {
  bind(false)
  resizeObserver?.disconnect()
  cancelAnimationFrame(rafId)
})
</script>

<template>
  <div ref="root" class="relative inline-flex">
    <span ref="triggerWrap" class="inline-flex" @click="toggle" @keydown="onTriggerKeydown">
      <slot name="trigger" :open="open" />
    </span>
    <Teleport to="body">
      <transition
        enter-active-class="transition-opacity duration-150 ease-out"
        enter-from-class="opacity-0"
        leave-active-class="transition-opacity duration-100 ease-in"
        leave-to-class="opacity-0"
      >
        <div
          v-if="open"
          ref="panel"
          role="menu"
          class="ui-popover fixed z-[100] min-w-44 rounded-md border border-border bg-popover p-1 shadow-lg shadow-black/20"
          :style="{ left: `${pos.x}px`, top: `${pos.y}px` }"
          @click="!keepOpen && close()"
          @keydown="onMenuArrowKeys($event, panel)"
        >
          <slot />
        </div>
      </transition>
    </Teleport>
  </div>
</template>
