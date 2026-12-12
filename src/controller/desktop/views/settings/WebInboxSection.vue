<script setup lang="ts">
/**
 * Settings → Inbox API on the web, laid out like the desktop's InboxApiSettings:
 * the help text and the master switch row. The switch, the base URL and the
 * bearer token stay on the desktop (the token never leaves the Host), so the
 * switch shows the Host's state read-only.
 */
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { Inbox, Lock } from 'lucide-vue-next'
import { Card, ToggleSwitch } from '@/components/ui'
import type { SettingsSnapshotSource } from '../../sources/settingsSnapshot'

const props = defineProps<{ source: SettingsSnapshotSource }>()

const { t } = useI18n()

const enabled = computed(() => !!props.source.snapshot.value?.inbox?.enabled)
</script>

<template>
  <Card body-class="p-4 space-y-4" data-settings-card="inbox">
    <template #header>
      <Inbox class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('settings.inboxApi.title') }}</span>
    </template>

    <p class="text-meta text-muted-foreground">{{ t('settings.inboxApi.help') }}</p>

    <!-- Master on/off switch (read-only here) -->
    <div class="flex items-center justify-between gap-4 rounded-lg border border-border/60 bg-muted/20 px-3.5 py-3">
      <div class="min-w-0">
        <p class="text-sm font-medium text-foreground">{{ t('settings.inboxApi.enable') }}</p>
        <p class="mt-0.5 text-meta text-muted-foreground">
          {{ enabled ? t('remoteDesktop.settings.statusOn') : t('remoteDesktop.settings.statusOff') }}
        </p>
      </div>
      <ToggleSwitch size="md" :checked="enabled" :label="t('settings.inboxApi.enable')" disabled />
    </div>

    <p class="flex items-start gap-1.5 text-meta text-muted-foreground leading-relaxed">
      <Lock class="mt-0.5 h-3 w-3 shrink-0" :stroke-width="1.75" />
      <span>{{ t('remoteDesktop.settings.inboxOnDesktop') }}</span>
    </p>
  </Card>
</template>
