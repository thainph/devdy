<script setup lang="ts">
/**
 * Settings → Devices on the web, as cards like the desktop's DevicesSettings
 * (ThisDeviceCard + RemotePhoneCard): this browser's link to the Host
 * (relay, Host fingerprint, Disconnect), then its push notifications — the
 * receive switch, a test send, the per-kind switches for this device — and
 * the devices that get the Host's notifications. Pairing, the Host's relay /
 * master password and removing devices stay on the desktop.
 */
import { computed, onMounted } from 'vue'
import { useI18n } from 'vue-i18n'
import { Loader2, LogOut, Monitor, Send, Smartphone } from 'lucide-vue-next'
import { Button, Card, ToggleSwitch } from '@/components/ui'
import type { PushStore } from '../../../pushStore'
import type { AppSettingsSource } from '../../sources/appSettings'

const props = defineProps<{
  relay: string
  fingerprint: string
  /** This browser's push store; null when the Host has no `push`. */
  push: PushStore | null
  /** The Host's settings source; null when it has no `app_settings` (no device list). */
  source: AppSettingsSource | null
}>()

const emit = defineEmits<{ disconnect: [] }>()

const { t } = useI18n()

onMounted(() => props.source?.loadDevices())

const s = computed(() => props.push?.state ?? null)
const ui = computed(() => props.push?.ui() ?? 'unsupported')

type Kind = 'pending' | 'done' | 'failed' | 'focus' | 'quota'
const RUN_KINDS: Kind[] = ['pending', 'done', 'failed']
// Focus reminders and quota alerts only from a Host that sends them.
const kinds = computed<Kind[]>(() => [
  ...RUN_KINDS,
  ...(['focus', 'quota'] as const).filter((k) => s.value?.events?.[k] !== undefined),
])
const hasQuota = computed(() => kinds.value.includes('quota'))
const switchable = computed(() => ui.value === 'on' || ui.value === 'off')
/** Per-device switches: subscribed, and a Host that can store them. */
const perDevice = computed(() => ui.value === 'on' && !!s.value?.deviceEvents)

function toggle(): void {
  const p = props.push
  if (!p || p.state.busy) return
  if (ui.value === 'on') void p.disable()
  else if (ui.value === 'off' && p.state.vapidKey) void p.enable()
}

function kindOn(k: Kind): boolean {
  return !!s.value?.events?.[k] && s.value?.deviceEvents?.[k] !== false
}

const devices = computed(() => props.source?.devices.value ?? null)
function fmtTime(ts: string | null | undefined): string {
  if (!ts) return t('remoteDesktop.settings.devicesNever')
  const d = new Date(ts)
  return Number.isNaN(d.getTime()) ? ts : d.toLocaleString()
}
</script>

<template>
  <div class="space-y-4">
    <!-- This browser and the Host it drives -->
    <Card data-settings-card="device">
      <template #header>
        <Monitor class="h-4 w-4 text-primary" :stroke-width="1.75" />
        <h3 class="text-sm font-semibold flex-1">{{ t('remoteDesktop.settings.device') }}</h3>
      </template>
      <div class="p-4 space-y-3">
        <ul class="divide-y divide-border/50 rounded-lg border border-border/60">
          <li class="flex items-center gap-3 px-3 py-2">
            <span class="flex-1 text-xs text-foreground">{{ t('remoteDesktop.settings.relay') }}</span>
            <span class="font-mono text-meta text-muted-foreground">{{ relay || '—' }}</span>
          </li>
          <li class="flex items-center gap-3 px-3 py-2">
            <span class="flex-1 text-xs text-foreground">{{ t('remoteDesktop.settings.host') }}</span>
            <span class="font-mono text-meta text-muted-foreground">{{ fingerprint || '—' }}</span>
          </li>
        </ul>
        <div class="flex justify-end">
          <Button variant="destructive" size="xs" data-disconnect @click="emit('disconnect')">
            <LogOut class="h-3 w-3" :stroke-width="1.75" />
            {{ t('controller.session.disconnect') }}
          </Button>
        </div>
      </div>
    </Card>

    <!-- Notifications: this browser's push, and the devices the Host notifies -->
    <Card v-if="push || source" data-settings-card="notifications">
      <template #header>
        <Smartphone class="h-4 w-4 text-primary" :stroke-width="1.75" />
        <h3 class="text-sm font-semibold flex-1">{{ t('controller.push.title') }}</h3>
      </template>
      <div class="p-4 space-y-4">
        <template v-if="push && s">
          <div class="flex items-center justify-between gap-3">
            <div class="min-w-0">
              <p class="text-xs text-foreground">{{ t('controller.push.receive') }}</p>
              <p class="mt-0.5 text-meta text-muted-foreground">{{ t(`controller.push.state.${ui}`) }}</p>
            </div>
            <div class="flex shrink-0 items-center gap-2">
              <Button v-if="ui === 'on'" variant="outline" size="xs" :disabled="s.busy" @click="push.sendTest()">
                <Send class="h-3 w-3" :stroke-width="1.75" />
                {{ t('controller.push.sendTest') }}
              </Button>
              <Loader2 v-if="s.busy" class="h-3.5 w-3.5 animate-spin text-muted-foreground" :stroke-width="2" />
              <ToggleSwitch
                v-if="switchable"
                size="md"
                :checked="ui === 'on'"
                :label="t('controller.push.receive')"
                :disabled="s.busy || (ui === 'off' && !s.vapidKey)"
                data-push-receive
                @toggle="toggle"
              />
            </div>
          </div>
          <p v-if="s.error" class="text-meta text-destructive">{{ t(`controller.push.errors.${s.error}`) }}</p>
          <p v-else-if="s.test" class="text-meta" :class="s.test === 'sent' ? 'text-success' : 'text-destructive'">
            {{ t(`controller.push.test.${s.test}`) }}
          </p>

          <div v-if="perDevice && s.events && s.deviceEvents" class="border-t border-border/50 pt-3">
            <p class="mb-2.5 text-xs font-medium text-foreground">{{ t('controller.push.deviceTitle') }}</p>
            <div class="grid grid-cols-2 gap-x-6 gap-y-2.5">
              <div v-for="k in kinds" :key="k" class="flex items-center justify-between gap-3">
                <div class="min-w-0">
                  <p class="text-xs text-foreground">{{ t(`controller.push.kindRows.${k}`) }}</p>
                  <p v-if="!s.events[k]" class="mt-0.5 text-meta text-muted-foreground">{{ t('controller.push.offOnDesktop') }}</p>
                </div>
                <ToggleSwitch
                  size="md"
                  :checked="kindOn(k)"
                  :label="t(`controller.push.kindRows.${k}`)"
                  :disabled="s.busy || !s.events[k]"
                  @toggle="push.setKind(k, s.deviceEvents[k] === false)"
                />
              </div>
            </div>
            <p v-if="hasQuota" class="mt-2.5 text-meta text-muted-foreground">{{ t('controller.push.quotaHint') }}</p>
            <p class="mt-1 text-meta text-muted-foreground">{{ t('controller.push.deviceHint') }}</p>
          </div>
          <div v-else-if="switchable && s.events" class="border-t border-border/50 pt-3">
            <p class="mb-2.5 text-xs font-medium text-foreground">{{ t('controller.push.sendsTitle') }}</p>
            <div class="grid grid-cols-2 gap-x-6 gap-y-2.5">
              <div v-for="k in kinds" :key="k" class="flex items-center justify-between gap-3">
                <p class="min-w-0 text-xs text-foreground">{{ t(`controller.push.kindRows.${k}`) }}</p>
                <span class="text-meta" :class="s.events[k] ? 'text-success' : 'text-muted-foreground'">
                  {{ s.events[k] ? t('controller.push.statusOn') : t('controller.push.statusOff') }}
                </span>
              </div>
            </div>
            <p class="mt-2.5 text-meta text-muted-foreground">{{ t('controller.push.kindsHint') }}</p>
          </div>
        </template>

        <div v-if="source" :class="push ? 'border-t border-border/50 pt-3' : ''" data-devices-list>
          <p class="mb-2 text-xs font-medium text-foreground">{{ t('remoteDesktop.settings.devicesList') }}</p>
          <p v-if="devices && !devices.length" class="text-meta text-muted-foreground">
            {{ t('remoteDesktop.settings.devicesNone') }}
          </p>
          <ul v-else-if="devices" class="divide-y divide-border/50 rounded-lg border border-border/60">
            <li v-for="d in devices" :key="d.id" class="flex items-center gap-3 px-3 py-2" :data-device="d.id">
              <Smartphone class="h-4 w-4 shrink-0 text-muted-foreground" :stroke-width="1.75" />
              <div class="min-w-0 flex-1">
                <p class="truncate text-xs font-medium text-foreground">{{ d.label || t('remoteDesktop.settings.devicesUnnamed') }}</p>
                <p class="text-meta text-muted-foreground">
                  {{ t('remoteDesktop.settings.devicesAdded', { at: fmtTime(d.created_at) }) }} ·
                  {{ t('remoteDesktop.settings.devicesLastOk', { at: fmtTime(d.last_ok_at) }) }}
                </p>
              </div>
            </li>
          </ul>
        </div>
      </div>
    </Card>
  </div>
</template>
