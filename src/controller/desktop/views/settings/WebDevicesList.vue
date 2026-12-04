<script setup lang="ts">
// Settings → Devices on the web: the devices that get this Host's
// notifications, as the desktop's Devices section lists them (labels and
// times; Test and Remove stay on the desktop).
import { onMounted } from 'vue'
import { useI18n } from 'vue-i18n'
import { Smartphone } from 'lucide-vue-next'
import type { AppSettingsSource } from '../../sources/appSettings'

const props = defineProps<{ source: AppSettingsSource }>()

const { t } = useI18n()

onMounted(() => props.source.loadDevices())

function fmtTime(ts: string | null | undefined): string {
  if (!ts) return t('remoteDesktop.settings.devicesNever')
  const d = new Date(ts)
  return Number.isNaN(d.getTime()) ? ts : d.toLocaleString()
}
</script>

<template>
  <div class="px-3 pb-3" data-devices-list>
    <p class="mb-2 text-xs font-medium text-foreground">{{ t('remoteDesktop.settings.devicesList') }}</p>
    <p v-if="source.devices.value && !source.devices.value.length" class="text-meta text-muted-foreground">
      {{ t('remoteDesktop.settings.devicesNone') }}
    </p>
    <ul v-else-if="source.devices.value" class="divide-y divide-border/50 rounded-lg border border-border/60 bg-card">
      <li v-for="d in source.devices.value" :key="d.id" class="flex items-center gap-3 px-3 py-2" :data-device="d.id">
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
</template>
