<script setup lang="ts">
/**
 * The Controller's desktop-browser layout (≥1024px), loaded lazily by Root so
 * the phone never downloads it. It shares the session (connection, stores,
 * pairing) with the phone layout: pairing reuses the phone's link / OTP screens,
 * then DesktopSession (router, platform, shell) takes over.
 */
import '@/i18n/controllerDesktop'
import { onMounted, provide } from 'vue'
import LinkEntryView from '../components/LinkEntryView.vue'
import OtpEntryView from '../components/OtpEntryView.vue'
import { FILE_STORE_KEY } from '../fileStore'
import { QUOTA_KEY } from '../quotaContext'
import { useControllerSession } from '../session'
import DesktopSession from './DesktopSession.vue'

const session = useControllerSession()
const { phase } = session.state
const { pairing } = session

provide(FILE_STORE_KEY, session.fileStore)
provide(QUOTA_KEY, session.quotaCtx)

onMounted(() => session.boot())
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
  <DesktopSession v-else />
</template>
