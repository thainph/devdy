<script setup lang="ts">
/**
 * Settings → Engines on the web (Remote Control desktop layout).
 * Engine status is read-only from a remote viewer; install/gc/uninstall are
 * desktop_only (spec §10). Path fields are removed (spec §6.3).
 * Hidden when the Host does not advertise the `engines_status` feature.
 */
import { onMounted } from 'vue'
import { useI18n } from 'vue-i18n'
import { Cpu } from 'lucide-vue-next'
import { Card } from '@/components/ui'
import { createEnginesStatusSource } from '../../sources/enginesStatus'

const { t } = useI18n()
const { available, status, load } = createEnginesStatusSource()

onMounted(() => load())

function stateClass(state: string): string {
  if (state === 'ok') return 'bg-success text-success-foreground border-success'
  if (state === 'installing' || state === 'outdated') return 'bg-warning text-warning-foreground border-warning'
  if (state === 'broken' || state === 'error') return 'bg-destructive text-destructive-foreground border-destructive'
  return 'bg-muted-foreground text-background border-muted-foreground'
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(0)} KB`
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(0)} MB`
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(1)} GB`
}
</script>

<template>
  <Card v-if="available" body-class="p-4" data-settings-card="engine">
    <template #header>
      <Cpu class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('engines.settings.title') }}</span>
    </template>

    <p v-if="!status" class="text-xs text-muted-foreground">{{ t('engines.settings.note') }}</p>

    <template v-else>
      <!-- Engine table -->
      <div class="grid grid-cols-[1fr_auto_auto] gap-x-3 gap-y-1.5 items-center">
        <span class="text-2xs font-semibold uppercase tracking-wider text-muted-foreground">{{ t('engines.settings.table.engine') }}</span>
        <span class="text-2xs font-semibold uppercase tracking-wider text-muted-foreground">{{ t('engines.settings.table.version') }}</span>
        <span class="text-2xs font-semibold uppercase tracking-wider text-muted-foreground">{{ t('engines.settings.table.status') }}</span>

        <template v-for="e in status.engines" :key="e.engine">
          <span class="text-xs capitalize">{{ e.engine }}</span>
          <span class="text-xs text-muted-foreground font-mono">{{ e.installedVersion ?? e.requiredVersion }}</span>
          <span
            class="text-2xs font-semibold px-1.5 py-0.5 rounded border w-fit"
            :class="stateClass(e.state)"
          >{{ t(`engines.state.${e.state}`) }}</span>
        </template>
      </div>

      <!-- Disk usage row -->
      <div v-if="status.disk.length" class="mt-3 pt-3 border-t border-border">
        <p class="text-2xs font-semibold uppercase tracking-wider text-muted-foreground mb-1.5">{{ t('engines.settings.disk.title') }}</p>
        <div class="flex gap-4 flex-wrap">
          <span v-for="d in status.disk" :key="d.engine" class="text-xs text-muted-foreground">
            <span class="capitalize">{{ d.engine }}</span>
            {{ ' · ' }}{{ t('engines.remote.inUse', { size: formatBytes(d.inUseBytes) }) }}
            <template v-if="d.oldBytes > 0">{{ ' + ' }}{{ t('engines.remote.old', { size: formatBytes(d.oldBytes) }) }}</template>
          </span>
        </div>
      </div>

      <!-- Desktop-only note for install/gc/uninstall -->
      <p class="mt-3 text-2xs text-muted-foreground italic">{{ t('engines.remote.desktopOnly') }}</p>
    </template>
  </Card>
</template>
