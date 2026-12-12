<script setup lang="ts">
/** Settings mirror: Backup. A file export / import on the desktop, so the
 * snapshot carries no state for it — the card only points at the desktop. */
import { useI18n } from 'vue-i18n'
import { ArchiveRestore } from 'lucide-vue-next'
import { Card } from '@/components/ui'

const { t } = useI18n()
</script>

<template>
  <Card body-class="p-4" data-settings-card="backup">
    <template #header>
      <ArchiveRestore class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('settings.sections.backup') }}</span>
    </template>

    <p class="text-meta leading-relaxed text-muted-foreground">
      {{ t('remoteDesktop.settings.backupOnDesktop') }}
    </p>
  </Card>
</template>
