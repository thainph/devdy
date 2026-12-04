<script setup lang="ts">
/**
 * The Controller's root: creates the ONE session (connection, stores, pairing —
 * ./session.ts) that the layouts share, and renders the phone layout (./App.vue).
 */
import { onBeforeUnmount, provide } from 'vue'
import PhoneApp from './App.vue'
import { CONTROLLER_SESSION_KEY, createControllerSession } from './session'

const session = createControllerSession()
provide(CONTROLLER_SESSION_KEY, session)

// Layout root class on <html>, so the phone's global rules stay its own.
document.documentElement.classList.add('ctl-phone')

onBeforeUnmount(() => session.close())
</script>

<template>
  <PhoneApp />
</template>
