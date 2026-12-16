<script setup lang="ts">
/**
 * Settings → Slack on the web (host feature `slack_accounts`), laid out like
 * the desktop's SlackSettings: the connected workspaces read-only (adding,
 * testing and removing them handles tokens, so only on the desktop), the
 * auto-translate switch, then the customers.
 */
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { Lock, Slack } from 'lucide-vue-next'
import { Card } from '@/components/ui'
import SlackAccountRow from '@/components/settings/SlackAccountRow.vue'
import type { AppSettingsSource } from '../../sources/appSettings'
import type { SettingsSnapshotSource } from '../../sources/settingsSnapshot'
import WebAutoTranslateRow from './WebAutoTranslateRow.vue'
import WebSlackCustomersSection from './WebSlackCustomersSection.vue'

const props = defineProps<{ source: SettingsSnapshotSource; app: AppSettingsSource | null }>()

const { t } = useI18n()
// The Host leaves the field out when there is none; null = snapshot not here yet.
const accounts = computed(() => props.source.snapshot.value && (props.source.snapshot.value.slack_accounts ?? []))
</script>

<template>
  <div class="space-y-4">
    <Card body-class="p-4 space-y-4" data-settings-card="slack">
      <template #header>
        <Slack class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
        <span class="text-xs font-semibold">{{ t('slack.settings.title') }}</span>
      </template>

      <div v-if="accounts" class="space-y-1.5">
        <h3 class="text-meta font-medium uppercase tracking-wider text-muted-foreground">{{ t('slack.settings.workspaces') }}</h3>
        <ul v-if="accounts.length" class="divide-y divide-border/50 rounded-md border border-border/60">
          <SlackAccountRow v-for="a in accounts" :key="a.id" :account="a" />
        </ul>
        <p
          v-else
          class="rounded-md border border-dashed border-border/70 px-3 py-4 text-center text-meta text-muted-foreground"
        >
          {{ t('slack.settings.emptyRemote') }}
        </p>
      </div>
      <p class="flex items-start gap-1.5 text-meta leading-relaxed text-muted-foreground">
        <Lock class="mt-0.5 h-3 w-3 shrink-0" :stroke-width="1.75" />
        <span>{{ t('slack.settings.onDesktop') }}</span>
      </p>

      <WebAutoTranslateRow v-if="app" provider="slack" :source="app" />
    </Card>

    <WebSlackCustomersSection :source="source" />
  </div>
</template>
