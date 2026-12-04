<script setup lang="ts">
/**
 * The Controller's root: creates the ONE session (connection, stores, pairing —
 * ./session.ts) and picks the layout by width. Below 1024px the phone layout
 * (./App.vue); from 1024px the desktop-browser layout (./desktop/DesktopApp.vue,
 * a lazy chunk the phone never downloads). Crossing the breakpoint swaps the
 * layout only: the session, its connection and pending acks carry on.
 *
 * The desktop layout is built screen by screen; until it ships it is opt-in per
 * browser: `?layout=desktop` turns it on (remembered), `?layout=phone` off.
 */
import { defineAsyncComponent, onBeforeUnmount, provide, ref, watchEffect } from 'vue'
import PhoneApp from './App.vue'
import { CONTROLLER_SESSION_KEY, createControllerSession } from './session'

/** The narrowest viewport that gets the desktop layout. */
const DESKTOP_MIN_WIDTH = 1024
const LAYOUT_KEY = 'devdy.controller.layout'

const DesktopApp = defineAsyncComponent(() => import('./desktop/DesktopApp.vue'))

const session = createControllerSession()
provide(CONTROLLER_SESSION_KEY, session)

/** Whether this browser opted into the desktop layout (see the header). */
function desktopLayoutEnabled(): boolean {
  try {
    const asked = new URLSearchParams(window.location.search).get('layout')
    if (asked === 'desktop' || asked === 'phone') localStorage.setItem(LAYOUT_KEY, asked)
    return localStorage.getItem(LAYOUT_KEY) === 'desktop'
  } catch {
    return false
  }
}

const enabled = desktopLayoutEnabled()
const wideQuery = window.matchMedia(`(min-width: ${DESKTOP_MIN_WIDTH}px)`)
const wide = ref(enabled && wideQuery.matches)
function onWidth(): void {
  wide.value = enabled && wideQuery.matches
}
if (enabled) wideQuery.addEventListener('change', onWidth)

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
