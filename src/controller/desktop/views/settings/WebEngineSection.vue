<script setup lang="ts">
/**
 * Settings → Engines on the web (Remote Control desktop layout).
 * Engine status is read-only from a remote viewer; install/gc/uninstall are
 * desktop_only (spec §10). Path fields are removed (spec §6.3).
 * Full status display (U10) will be added once the host exposes engines.status
 * via the Remote protocol. For now, show a placeholder so the card renders
 * without breaking.
 */
import { useI18n } from 'vue-i18n'
import { Cpu } from 'lucide-vue-next'
import { Card } from '@/components/ui'

const { t } = useI18n()
</script>

<template>
  <Card body-class="p-4" data-settings-card="engine">
    <template #header>
      <Cpu class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('engines.settings.title') }}</span>
    </template>
    <p class="text-xs text-muted-foreground">{{ t('engines.settings.note') }}</p>
  </Card>
</template>
