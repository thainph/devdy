<script setup lang="ts">
/**
 * Connection state in the header's top-right corner, as one icon: spinner
 * while (re)connecting, Wifi when live, WifiOff otherwise — tinted by health.
 * A tap opens the details: status / E2E, Host fingerprint, relay, connected
 * since, and Disconnect (asks once more first) — from the connection the root
 * provides ({@link CONNECTION_KEY}).
 */
import { computed, inject, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { Loader2, ShieldCheck, Wifi, WifiOff } from 'lucide-vue-next'
import { relayHost, shortFingerprint } from '@/lib/controllerConnectionInfo'
import type { ConnStatus } from '../connection'
import { CONNECTION_KEY } from '../connectionContext'

const props = defineProps<{
  status: ConnStatus
  live: boolean
  statusLabel: string
  hostFingerprint: string | null
}>()

const { t } = useI18n()
const ctx = inject(CONNECTION_KEY, null)

const connected = computed(() => props.status === 'connected')
const healthy = computed(() => connected.value && props.live)
const busy = computed(() => ['joining', 'handshaking', 'reconnecting'].includes(props.status))
const tone = computed(() =>
  healthy.value ? 'text-success' : props.status === 'error' ? 'text-destructive' : 'text-warning',
)
const tooltip = computed(() =>
  props.hostFingerprint
    ? `${props.statusLabel} · ${t('controller.session.verifiedFingerprint', { fp: props.hostFingerprint })}`
    : props.statusLabel,
)

const open = ref(false)
const confirming = ref(false)
function toggle(): void {
  open.value = !open.value
  confirming.value = false
}
function close(): void {
  open.value = false
  confirming.value = false
}
function disconnect(): void {
  close()
  ctx?.disconnect()
}

const relay = computed(() => (ctx?.relayUrl.value ? relayHost(ctx.relayUrl.value) : null))
const fingerprint = computed(() => (props.hostFingerprint ? shortFingerprint(props.hostFingerprint) : null))
const since = computed(() => {
  const at = ctx?.connectedSince.value
  if (!healthy.value || !at) return null
  return new Date(at).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
})
</script>

<template>
  <div class="relative shrink-0">
    <button
      type="button"
      class="inline-flex h-11 w-11 items-center justify-center rounded-full cursor-pointer hover:bg-accent"
      :class="[tone, open ? 'bg-accent' : '']"
      :title="tooltip"
      :aria-label="tooltip"
      :aria-expanded="open"
      aria-haspopup="dialog"
      @click="toggle"
    >
      <Loader2 v-if="busy" class="h-4 w-4 animate-spin" :stroke-width="2" />
      <Wifi v-else-if="connected" class="h-4 w-4" :stroke-width="2" />
      <WifiOff v-else class="h-4 w-4" :stroke-width="2" />
    </button>

    <template v-if="open">
      <div class="fixed inset-0 z-40" aria-hidden="true" @click="close" />
      <div
        role="dialog"
        :aria-label="t('controller.connection.title')"
        class="ctl-popover absolute right-0 top-full z-50 mt-1 w-[17rem] max-w-[calc(100vw-1rem)] rounded-2xl border border-border bg-popover py-1.5 text-sm text-popover-foreground shadow-xl"
      >
        <p class="flex items-center gap-2 px-3.5 py-2 font-semibold">
          <ShieldCheck v-if="healthy" class="h-4 w-4 shrink-0 text-success" :stroke-width="2" />
          <component :is="busy ? Loader2 : WifiOff" v-else class="h-4 w-4 shrink-0" :class="[tone, busy ? 'animate-spin' : '']" :stroke-width="2" />
          <span class="min-w-0">{{ healthy ? t('controller.connection.secure') : statusLabel }}</span>
        </p>
        <dl
          v-if="fingerprint || relay || since"
          class="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1.5 border-t border-border/60 px-3.5 py-2.5 text-xs"
        >
          <template v-if="fingerprint">
            <dt class="text-muted-foreground">{{ t('controller.connection.fingerprint') }}</dt>
            <dd class="truncate text-right font-mono" :title="hostFingerprint ?? undefined">{{ fingerprint }}</dd>
          </template>
          <template v-if="relay">
            <dt class="text-muted-foreground">{{ t('controller.connection.relay') }}</dt>
            <dd class="truncate text-right font-mono">{{ relay }}</dd>
          </template>
          <template v-if="since">
            <dt class="text-muted-foreground">{{ t('controller.connection.since') }}</dt>
            <dd class="text-right tabular-nums">{{ since }}</dd>
          </template>
        </dl>
        <div v-if="ctx" class="border-t border-border/60 pt-1">
          <template v-if="confirming">
            <p class="px-3.5 pt-1.5 pb-2 text-xs text-muted-foreground">{{ t('controller.confirm.disconnectBody') }}</p>
            <div class="grid grid-cols-2 gap-2 px-2 pb-1">
              <button
                type="button"
                class="h-11 rounded-xl font-medium hover:bg-accent cursor-pointer"
                @click="confirming = false"
              >
                {{ t('controller.connection.cancel') }}
              </button>
              <button
                type="button"
                class="h-11 rounded-xl bg-destructive font-medium text-destructive-foreground cursor-pointer"
                @click="disconnect"
              >
                {{ t('controller.confirm.confirmDisconnect') }}
              </button>
            </div>
          </template>
          <button
            v-else
            type="button"
            class="flex h-11 w-full items-center gap-2 px-3.5 text-left font-medium text-destructive hover:bg-destructive/10 cursor-pointer"
            @click="confirming = true"
          >
            <WifiOff class="h-4 w-4 shrink-0" :stroke-width="2" />
            {{ t('controller.session.disconnect') }}
          </button>
        </div>
      </div>
    </template>
  </div>
</template>
