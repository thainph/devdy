<script setup lang="ts">
/**
 * Settings mirror: a read-only list of linked accounts for one provider
 * (GitHub, GitLab, AWS, Azure, Google). Labels and usernames only — no secrets.
 */
import { useI18n } from 'vue-i18n'
import { CheckCircle2 } from 'lucide-vue-next'
import { Card } from '@/components/ui'
import type { LucideIcon } from 'lucide-vue-next'
import type { SettingsAccountEntry } from '../../../protocol'

const props = defineProps<{
  icon: LucideIcon
  titleKey: string
  accounts: SettingsAccountEntry[]
  cardAttr: string
}>()

const { t } = useI18n()
</script>

<template>
  <Card :body-class="'p-0 overflow-hidden'" :data-settings-card="props.cardAttr">
    <template #header>
      <component :is="props.icon" class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t(props.titleKey) }}</span>
    </template>

    <div v-if="props.accounts.length === 0" class="px-4 py-3 text-meta text-muted-foreground">
      {{ t('remoteDesktop.settings.accountsNone') }}
    </div>
    <ul v-else class="divide-y divide-border/60">
      <li
        v-for="acct in props.accounts"
        :key="acct.id"
        class="flex items-center gap-3 px-4 py-2.5"
      >
        <div class="min-w-0 flex-1">
          <div class="flex items-center gap-1.5">
            <span class="text-sm font-medium text-foreground">{{ acct.label }}</span>
            <span
              v-if="acct.is_default"
              class="rounded-sm bg-primary/10 px-1.5 py-0.5 text-[10px] font-semibold text-primary"
            >
              {{ t('remoteDesktop.settings.accountDefault') }}
            </span>
          </div>
          <div v-if="acct.detail" class="text-meta text-muted-foreground">{{ acct.detail }}</div>
        </div>
        <CheckCircle2
          class="h-3.5 w-3.5 shrink-0 text-green-500"
          :stroke-width="1.75"
          :title="t('remoteDesktop.settings.accountConnected')"
        />
      </li>
    </ul>
  </Card>
</template>
