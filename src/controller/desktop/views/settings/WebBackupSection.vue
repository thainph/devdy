<script setup lang="ts">
/**
 * Settings → Backup on the web, laid out like the desktop's SettingsBackup:
 * the same header and help text. Export / import read and write a file on the
 * Host's disk (with an optional secrets password), so they stay on the desktop.
 */
import { useI18n } from 'vue-i18n'
import { ArchiveRestore, Lock } from 'lucide-vue-next'
import { Card } from '@/components/ui'

const { t } = useI18n()
</script>

<template>
  <Card body-class="p-4 space-y-5" data-settings-card="backup">
    <template #header>
      <ArchiveRestore class="h-4 w-4 text-primary" :stroke-width="1.75" />
      <h3 class="text-sm font-semibold flex-1">{{ t('settings.backup.title') }}</h3>
    </template>

    <p class="text-meta text-muted-foreground">{{ t('settings.backup.help') }}</p>

    <p class="flex items-start gap-1.5 text-meta text-muted-foreground leading-relaxed">
      <Lock class="mt-0.5 h-3 w-3 shrink-0" :stroke-width="1.75" />
      <span>{{ t('remoteDesktop.settings.backupOnDesktop') }}</span>
    </p>
  </Card>
</template>
