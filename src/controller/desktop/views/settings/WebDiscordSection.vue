<script setup lang="ts">
/**
 * Settings → Discord on the web (host feature `slack_accounts`): the
 * auto-translate switch. The bot token is entered on the desktop only.
 */
import { useI18n } from 'vue-i18n'
import { Lock, MessageSquare } from 'lucide-vue-next'
import { Card } from '@/components/ui'
import type { AppSettingsSource } from '../../sources/appSettings'
import WebAutoTranslateRow from './WebAutoTranslateRow.vue'

defineProps<{ app: AppSettingsSource | null }>()

const { t } = useI18n()
</script>

<template>
  <Card body-class="p-4 space-y-4" data-settings-card="discord">
    <template #header>
      <MessageSquare class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('settings.sections.discord') }}</span>
    </template>
    <p class="flex items-start gap-1.5 text-meta leading-relaxed text-muted-foreground">
      <Lock class="mt-0.5 h-3 w-3 shrink-0" :stroke-width="1.75" />
      <span>{{ t('slack.autoTranslate.discordOnDesktop') }}</span>
    </p>
    <WebAutoTranslateRow v-if="app" provider="discord" :source="app" />
  </Card>
</template>
