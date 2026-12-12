<script setup lang="ts">
/** Settings mirror: Backup summary (read-only). */
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { ArchiveRestore } from 'lucide-vue-next'
import { Card } from '@/components/ui'
import type { SettingsSnapshotSource } from '../../sources/settingsSnapshot'

const props = defineProps<{ source: SettingsSnapshotSource }>()

const { t } = useI18n()

const backup = computed(() => props.source.snapshot.value?.backup ?? null)
</script>

<template>
  <Card body-class="p-4 space-y-3" data-settings-card="backup">
    <template #header>
      <ArchiveRestore class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('settings.sections.backup') }}</span>
    </template>

    <dl class="divide-y divide-border/60 overflow-hidden rounded-lg border border-border text-sm">
      <div class="flex items-center gap-3 px-3 py-2.5">
        <dt class="flex-1 text-muted-foreground">{{ t('remoteDesktop.settings.backupEnabled') }}</dt>
        <dd class="font-medium">
          <span v-if="backup?.enabled" class="text-green-600 dark:text-green-400">{{ t('remoteDesktop.settings.backupOn') }}</span>
          <span v-else class="text-muted-foreground">{{ t('remoteDesktop.settings.backupOff') }}</span>
        </dd>
      </div>
      <div v-if="backup?.path" class="flex items-center gap-3 px-3 py-2.5">
        <dt class="flex-1 text-muted-foreground">{{ t('remoteDesktop.settings.backupPath') }}</dt>
        <dd class="max-w-[220px] truncate font-mono text-meta">{{ backup.path }}</dd>
      </div>
      <div v-if="backup?.last_backup" class="flex items-center gap-3 px-3 py-2.5">
        <dt class="flex-1 text-muted-foreground">{{ t('remoteDesktop.settings.backupLast') }}</dt>
        <dd class="text-meta text-muted-foreground">{{ backup.last_backup }}</dd>
      </div>
    </dl>

    <p class="text-meta leading-relaxed text-muted-foreground">
      {{ t('remoteDesktop.settings.backupOnDesktop') }}
    </p>
  </Card>
</template>
