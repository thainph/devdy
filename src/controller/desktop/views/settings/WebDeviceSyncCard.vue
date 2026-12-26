<script setup lang="ts">
/**
 * Settings → Devices, "Sync between machines" on the web (host feature `device_sync`), like
 * the desktop's DeviceSyncCard: the last pull on the Host and the entry to the sync dialog,
 * which runs the shared {@link DeviceSyncFlow}. History / undo stay on the desktop app.
 * Closing the dialog discards a plan under review; a running step carries on.
 */
import { computed, onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { ArrowDownToLine } from 'lucide-vue-next'
import { Button, Card, Modal } from '@/components/ui'
import { syncDay } from '@/lib/deviceSync'
import { createDeviceSyncFlow } from '../../../deviceSync'
import DeviceSyncFlow from '../../../components/DeviceSyncFlow.vue'

const { t } = useI18n()
const flow = createDeviceSyncFlow()
const open = ref(false)

onMounted(() => flow.loadDevices())

const last = computed(() => flow.state.last)
const label = computed(() => {
  const l = last.value
  const day = l ? syncDay(l.at) : null
  if (!l || !day) return null
  const d = new Date(l.at)
  const time = d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
  const when = day === 'earlier'
    ? t('deviceSync.last.earlier', { date: d.toLocaleDateString(), time })
    : t(`deviceSync.last.${day}`, { time })
  return t('deviceSync.last.line', { when, name: l.sourceAlias || `Devdy · ${l.sourceDeviceId.slice(0, 8)}` })
})

function close(): void {
  open.value = false
  const step = flow.state.step
  if (step !== 'analyzing' && step !== 'applying') flow.reset()
}
</script>

<template>
  <Card data-settings-card="device-sync">
    <template #header>
      <ArrowDownToLine class="h-4 w-4 text-primary" :stroke-width="1.75" />
      <h3 class="text-sm font-semibold flex-1">{{ t('deviceSync.card.title') }}</h3>
    </template>
    <div class="flex items-center gap-4 p-4">
      <div class="min-w-0 flex-1 space-y-1">
        <p v-if="label && last" class="text-xs">
          {{ label }}
          <span class="text-muted-foreground">· {{ t('deviceSync.last.counts', { n: last.categories, created: last.created, updated: last.updated }) }}</span>
        </p>
        <p v-else class="text-xs text-muted-foreground">{{ t('deviceSync.last.never') }}</p>
        <p class="text-meta text-muted-foreground">{{ t('controller.deviceSync.intro') }}</p>
      </div>
      <Button variant="outline" size="sm" data-device-sync-open @click="open = true">
        <ArrowDownToLine class="h-3.5 w-3.5" :stroke-width="1.75" />{{ t('deviceSync.open') }}…
      </Button>
    </div>
  </Card>
  <Modal :open="open" :title="t('deviceSync.title')" size="lg" scroll-body :dismiss-on-overlay="false" @close="close">
    <DeviceSyncFlow :flow="flow" />
  </Modal>
</template>
