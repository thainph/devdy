<script setup lang="ts">
/** Settings mirror: Slack customers summary (read-only). */
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { UserCheck } from 'lucide-vue-next'
import { Card } from '@/components/ui'
import type { SettingsSnapshotSource } from '../../sources/settingsSnapshot'

const props = defineProps<{ source: SettingsSnapshotSource }>()

const { t } = useI18n()

const slack = computed(() => props.source.snapshot.value?.slack_customers ?? null)
</script>

<template>
  <Card body-class="p-4 space-y-3" data-settings-card="slackCustomers">
    <template #header>
      <UserCheck class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('settings.sections.slackCustomers') }}</span>
    </template>

    <dl class="divide-y divide-border/60 overflow-hidden rounded-lg border border-border text-sm">
      <div class="flex items-center gap-3 px-3 py-2.5">
        <dt class="flex-1 text-muted-foreground">{{ t('remoteDesktop.settings.slackCustomersCount') }}</dt>
        <dd class="font-medium tabular-nums">{{ slack?.count ?? 0 }}</dd>
      </div>
      <div v-if="slack?.workspace" class="flex items-center gap-3 px-3 py-2.5">
        <dt class="flex-1 text-muted-foreground">{{ t('remoteDesktop.settings.slackWorkspace') }}</dt>
        <dd class="text-meta">{{ slack.workspace }}</dd>
      </div>
    </dl>

    <p class="text-meta leading-relaxed text-muted-foreground">
      {{ t('remoteDesktop.settings.slackCustomersOnDesktop') }}
    </p>
  </Card>
</template>
