<script setup lang="ts">
/**
 * The Controller's desktop-browser layout (≥1024px), loaded lazily by Root so
 * the phone never downloads it. It shares the session (connection, stores,
 * pairing) with the phone layout: pairing reuses the phone's link / OTP screens,
 * then the shell takes over.
 */
import '@/i18n/controllerDesktop'
import { onBeforeUnmount, onMounted, provide } from 'vue'
import { PLATFORM_KEY } from '@/lib/platform'
import LinkEntryView from '../components/LinkEntryView.vue'
import OtpEntryView from '../components/OtpEntryView.vue'
import { FILE_STORE_KEY } from '../fileStore'
import { QUOTA_KEY } from '../quotaContext'
import { useControllerSession } from '../session'
import DesktopShell from './DesktopShell.vue'
import { createWebPlatform } from './platform'
import { createSurfaceRouter, SURFACE_ROUTER_KEY } from './surfaceRouter'

const session = useControllerSession()
const { phase } = session.state
const { pairing } = session

const router = createSurfaceRouter(
  (runId) => session.runStore.state.runList.find((r) => r.id === runId)?.project_id,
)
provide(SURFACE_ROUTER_KEY, router)
provide(PLATFORM_KEY, createWebPlatform(router.openSession))
provide(FILE_STORE_KEY, session.fileStore)
provide(QUOTA_KEY, session.quotaCtx)

onMounted(() => session.boot())
onBeforeUnmount(() => router.dispose())
</script>

<template>
  <LinkEntryView v-if="phase === 'link'" @link="session.onLink" @granted="session.onGranted" />
  <OtpEntryView
    v-else-if="phase === 'otp'"
    :short-fingerprint="pairing.shortFingerprint.value"
    :connecting="pairing.connecting.value"
    :error="pairing.error.value"
    @otp="session.submitOtp"
    @other-link="session.useOtherLink"
  />
  <DesktopShell v-else />
</template>
