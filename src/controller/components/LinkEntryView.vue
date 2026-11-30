<script setup lang="ts">
/**
 * Link entry (Phase 4): auto-parse the session link from the URL hash (a QR is a
 * clickable controller URL) and, on success, emit `link` WITHOUT connecting —
 * the parent then connects and waits for the Host OTP gate. A parse failure just
 * leaves the manual paste box for the user.
 */
import { onMounted, ref, useId } from 'vue'
import { useI18n } from 'vue-i18n'
import { KeyRound, Link2, Loader2, ShieldCheck } from 'lucide-vue-next'
import { Button, Input, Textarea } from '@/components/ui'
import { parseSessionLink, SessionLinkParseError, type SessionLinkPayload } from '../protocol'
import { LoginError, loginWithPassword, type LoginGrant } from '../login'
import { DEVICE_ALIAS_RE } from '@/lib/remoteLogin'

const { t } = useI18n()
/** Prefix for label / error-message ids. */
const fid = useId()

const emit = defineEmits<{ link: [payload: SessionLinkPayload]; granted: [grant: LoginGrant] }>()

// Password login: for when the link is lost. The owner's master password alone
// reaches the Host through its login slot; the optional device name picks
// which Host when several share the relay (remembered for next time).
const DEVICE_KEY = 'devdy.controller.loginDevice'
const device = ref(readDevice())
const password = ref('')
const loggingIn = ref(false)
const loginError = ref<string | null>(null)

function readDevice(): string {
  try {
    return localStorage.getItem(DEVICE_KEY) ?? ''
  } catch {
    return ''
  }
}

function rememberDevice(name: string): void {
  try {
    if (name) localStorage.setItem(DEVICE_KEY, name)
    else localStorage.removeItem(DEVICE_KEY)
  } catch {
    // storage unavailable (private mode) — just don't remember
  }
}

async function submitPassword(): Promise<void> {
  if (loggingIn.value) return
  const name = device.value.trim().toLowerCase()
  if (!DEVICE_ALIAS_RE.test(name)) {
    loginError.value = t('controller.link.deviceInvalid')
    return
  }
  if (!password.value) {
    loginError.value = t('controller.link.passwordFirst')
    return
  }
  loggingIn.value = true
  loginError.value = null
  rememberDevice(name)
  try {
    const grant = await loginWithPassword(password.value, { device: name })
    password.value = ''
    emit('granted', grant)
  } catch (e) {
    const code = e instanceof LoginError ? e.code : 'network'
    loginError.value =
      code === 'wrong_password'
        ? t('controller.link.loginWrongPassword')
        : code === 'host_offline'
          ? t('controller.link.loginHostOffline')
          : t('controller.link.loginNetwork')
  } finally {
    loggingIn.value = false
  }
}

const manual = ref('')
const error = ref<string | null>(null)
const autoFromUrl = ref(false)

function tryLink(raw: string): void {
  error.value = null
  try {
    emit('link', parseSessionLink(raw))
  } catch (e) {
    error.value = e instanceof SessionLinkParseError ? e.message : t('controller.link.couldNotRead')
  }
}

function submitManual(): void {
  if (!manual.value.trim()) {
    error.value = t('controller.link.pasteFirst')
    return
  }
  tryLink(manual.value)
}

// A QR that is a controller deep-link lands here with the params in the hash.
onMounted(() => {
  const hash = window.location.hash.replace(/^#/, '')
  if (!hash) return
  try {
    const payload = parseSessionLink(
      hash.includes('=') || hash.startsWith('{') ? hash : decodeURIComponent(hash),
    )
    autoFromUrl.value = true
    emit('link', payload)
  } catch {
    // Not a valid link in the URL — show the manual entry.
  }
})
</script>

<template>
  <div class="app-shell min-h-dvh flex items-center justify-center px-4 py-10 bg-background text-foreground">
    <div class="w-full max-w-md space-y-6">
      <div class="text-center space-y-2">
        <div class="inline-flex h-12 w-12 items-center justify-center rounded-xl bg-primary/15 text-primary">
          <ShieldCheck class="h-6 w-6" :stroke-width="1.75" />
        </div>
        <h1 class="text-lg font-semibold">{{ t('controller.link.title') }}</h1>
        <p class="text-sm text-subtle-foreground">
          {{ t('controller.link.subtitle') }}
        </p>
      </div>

      <div v-if="autoFromUrl" class="text-center text-sm text-subtle-foreground">
        {{ t('controller.link.connectingFromScan') }}
      </div>

      <div class="space-y-3">
        <label :for="`${fid}-link`" class="block text-xs font-medium uppercase tracking-wider text-subtle-foreground">
          {{ t('controller.link.controllerLink') }}
        </label>
        <Textarea
          :id="`${fid}-link`"
          v-model="manual"
          :invalid="!!error"
          :aria-describedby="error ? `${fid}-link-err` : undefined"
          :rows="4"
          :placeholder="t('controller.link.linkPlaceholder')"
          class="font-mono text-xs"
          @keydown.meta.enter="submitManual"
          @keydown.ctrl.enter="submitManual"
        />
        <Button variant="primary" class="w-full" @click="submitManual">
          <Link2 class="h-4 w-4" :stroke-width="2" /> {{ t('controller.link.continue') }}
        </Button>
        <p v-if="error" :id="`${fid}-link-err`" class="text-sm text-destructive text-center">{{ error }}</p>
      </div>

      <div class="space-y-3 border-t border-border pt-6">
        <h2 :id="`${fid}-pw`" class="block text-xs font-medium uppercase tracking-wider text-subtle-foreground">
          {{ t('controller.link.passwordLabel') }}
        </h2>
        <form class="space-y-3" :aria-labelledby="`${fid}-pw`" @submit.prevent="submitPassword">
          <Input
            v-model="device"
            autocomplete="off"
            autocapitalize="none"
            spellcheck="false"
            :aria-label="t('controller.link.deviceLabel')"
            :placeholder="t('controller.link.devicePlaceholder')"
            :disabled="loggingIn"
          />
          <Input
            v-model="password"
            type="password"
            autocomplete="current-password"
            :aria-label="t('controller.link.passwordPlaceholder')"
            :placeholder="t('controller.link.passwordPlaceholder')"
            :invalid="!!loginError"
            :aria-describedby="loginError ? `${fid}-pw-err` : undefined"
            :disabled="loggingIn"
          />
          <Button type="submit" variant="outline" class="w-full" :disabled="loggingIn">
            <Loader2 v-if="loggingIn" class="h-4 w-4 animate-spin" :stroke-width="2" />
            <KeyRound v-else class="h-4 w-4" :stroke-width="2" />
            {{ loggingIn ? t('controller.link.passwordWorking') : t('controller.link.passwordLogin') }}
          </Button>
        </form>
        <p v-if="loginError" :id="`${fid}-pw-err`" class="text-sm text-destructive text-center">{{ loginError }}</p>
        <p class="text-[11px] leading-relaxed text-subtle-foreground text-center">
          {{ t('controller.link.passwordHint') }}
        </p>
      </div>

      <p class="text-[11px] leading-relaxed text-subtle-foreground text-center">
        {{ t('controller.link.e2eNote') }}
      </p>
    </div>
  </div>
</template>
