<script setup lang="ts">
/** Settings mirror: Inbox summary (read-only). */
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { Inbox } from 'lucide-vue-next'
import { Card } from '@/components/ui'
import type { SettingsSnapshotSource } from '../../sources/settingsSnapshot'

const props = defineProps<{ source: SettingsSnapshotSource }>()

const { t } = useI18n()

const inbox = computed(() => props.source.snapshot.value?.inbox ?? null)
</script>

<template>
  <Card body-class="p-4 space-y-3" data-settings-card="inbox">
    <template #header>
      <Inbox class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('settings.sections.inbox') }}</span>
    </template>

    <dl class="divide-y divide-border/60 overflow-hidden rounded-lg border border-border text-sm">
      <div class="flex items-center gap-3 px-3 py-2.5">
        <dt class="flex-1 text-muted-foreground">{{ t('remoteDesktop.settings.inboxEnabled') }}</dt>
        <dd class="font-medium">
          <span v-if="inbox?.enabled" class="text-green-600 dark:text-green-400">{{ t('remoteDesktop.settings.backupOn') }}</span>
          <span v-else class="text-muted-foreground">{{ t('remoteDesktop.settings.backupOff') }}</span>
        </dd>
      </div>
      <div v-if="inbox?.email" class="flex items-center gap-3 px-3 py-2.5">
        <dt class="flex-1 text-muted-foreground">{{ t('remoteDesktop.settings.inboxEmail') }}</dt>
        <dd class="text-meta">{{ inbox.email }}</dd>
      </div>
    </dl>

    <p class="text-meta leading-relaxed text-muted-foreground">
      {{ t('remoteDesktop.settings.inboxOnDesktop') }}
    </p>
  </Card>
</template>
