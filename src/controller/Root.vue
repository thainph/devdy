<script setup lang="ts">
/**
 * The Controller's root: creates the ONE session (connection, stores, pairing —
 * ./session.ts) and picks the layout by width. The default is auto: desktop at
 * ≥1024px, phone otherwise. Per-browser overrides: `?layout=phone` forces phone,
 * `?layout=desktop` forces desktop, `?layout=auto` resets — all remembered in
 * localStorage. The Settings pane has a 3-way picker too.
 *
 * Crossing the breakpoint or changing the choice swaps the layout only: the
 * session, its connection and pending acks carry on.
 */
import { computed, defineAsyncComponent, onBeforeUnmount, provide, ref, watch, watchEffect } from 'vue'
import PhoneApp from './App.vue'
import { CONTROLLER_SESSION_KEY, createControllerSession } from './session'
import { LAYOUT_CHOICE_KEY, readLayoutChoice, saveLayoutChoice, type LayoutChoice } from './layoutPreference'

/** The narrowest viewport that gets the desktop layout in auto mode. */
const DESKTOP_MIN_WIDTH = 1024

const DesktopApp = defineAsyncComponent(() => import('./desktop/DesktopApp.vue'))

const session = createControllerSession()
provide(CONTROLLER_SESSION_KEY, session)

const choiceRef = ref<LayoutChoice>(readLayoutChoice())
provide(LAYOUT_CHOICE_KEY, choiceRef)

watch(choiceRef, (c) => saveLayoutChoice(c))

const wideQuery = window.matchMedia(`(min-width: ${DESKTOP_MIN_WIDTH}px)`)
const isWide = ref(wideQuery.matches)
const onWidth = (): void => { isWide.value = wideQuery.matches }
wideQuery.addEventListener('change', onWidth)

/** True when the desktop layout should be shown. */
const wide = computed<boolean>(() => {
  if (choiceRef.value === 'phone') return false
  return isWide.value
})

// Layout root classes on <html>, so each layout's global rules stay its own.
watchEffect(() => {
  const root = document.documentElement
  root.classList.toggle('ctl-desktop', wide.value)
  root.classList.toggle('ctl-phone', !wide.value)
})

onBeforeUnmount(() => {
  wideQuery.removeEventListener('change', onWidth)
  session.close()
})
</script>

<template>
  <DesktopApp v-if="wide" />
  <PhoneApp v-else />
</template>
