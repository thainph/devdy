<script setup lang="ts">
/**
 * Settings → Slack customers on the web, laid out like the desktop's
 * SlackCustomersSettings: header, help text, then the customers. The Host's
 * snapshot carries only how many there are (names, avatars and projects stay
 * on the desktop), so the list is a count with the desktop's empty state.
 */
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { Lock, UserCheck } from 'lucide-vue-next'
import { Card } from '@/components/ui'
import type { SettingsSnapshotSource } from '../../sources/settingsSnapshot'

const props = defineProps<{ source: SettingsSnapshotSource }>()

const { t } = useI18n()

const count = computed(() => props.source.snapshot.value?.slack_customers?.count ?? 0)
</script>

<template>
  <Card body-class="p-4 space-y-3" data-settings-card="slackCustomers">
    <template #header>
      <UserCheck class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="flex-1 text-xs font-semibold">{{ t('settings.slackCustomers.title') }}</span>
    </template>

    <p class="text-meta text-muted-foreground">{{ t('settings.slackCustomers.help') }}</p>

    <p
      v-if="count === 0"
      class="rounded-md border border-dashed border-border/70 px-3 py-4 text-center text-meta text-muted-foreground"
    >
      {{ t('settings.slackCustomers.empty') }}
    </p>
    <ul v-else class="divide-y divide-border/50 rounded-md border border-border/60">
      <li class="flex items-center gap-2.5 px-3 py-2">
        <p class="min-w-0 flex-1 truncate text-xs font-medium text-foreground">{{ t('remoteDesktop.settings.slackCustomersCount') }}</p>
        <span class="text-xs font-medium tabular-nums text-foreground">{{ count }}</span>
      </li>
    </ul>

    <p class="flex items-start gap-1.5 text-meta text-muted-foreground leading-relaxed">
      <Lock class="mt-0.5 h-3 w-3 shrink-0" :stroke-width="1.75" />
      <span>{{ t('remoteDesktop.settings.slackCustomersOnDesktop') }}</span>
    </p>
  </Card>
</template>
