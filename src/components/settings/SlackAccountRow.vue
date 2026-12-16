<script setup lang="ts">
// One connected Slack workspace (desktop and web Settings): its name, host and
// user, what its token lacks, how the last test went (`tested` = it worked).
// Actions come through the slot (none on the web).
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { Banner } from '@/components/ui'
import type { SlackAccount } from '@/lib/slackAccounts'

const props = defineProps<{ account: SlackAccount; error?: string | null; tested?: boolean }>()
const { t } = useI18n()

const status = computed(() => {
  const { verified, isBot } = props.account
  if (!verified) return t('slack.settings.unverified')
  if (isBot === null) return t('slack.settings.connected')
  return t(isBot ? 'slack.settings.botToken' : 'slack.settings.userToken')
})
const meta = computed(() =>
  [
    props.account.host,
    props.account.userName,
    status.value,
  ]
    .filter(Boolean)
    .join(' · '),
)
</script>

<template>
  <li class="space-y-2 rounded-md border border-border p-3">
    <div class="flex flex-wrap items-center gap-2">
      <div class="min-w-0 flex-1 basis-40">
        <p class="truncate text-sm font-medium text-foreground">{{ account.teamName || t('slack.settings.unnamed') }}</p>
        <p class="truncate text-meta text-muted-foreground" :title="meta">{{ meta }}</p>
      </div>
      <div v-if="$slots.default" class="flex shrink-0 items-center gap-1"><slot /></div>
    </div>
    <Banner v-if="tested" tone="success" live>
      <p class="font-medium text-success">{{ t('slack.settings.testOk') }}</p>
      <p v-if="account.missingScopes?.length === 0" class="mt-1 text-muted-foreground">{{ t('slack.settings.scopesOk') }}</p>
    </Banner>
    <Banner v-if="account.missingScopes?.length">
      <p>{{ t('slack.settings.missingScopes', { scopes: account.missingScopes.join(', ') }) }}</p>
      <p v-if="$slots.default" class="text-muted-foreground">{{ t('slack.settings.missingScopesHow') }}</p>
    </Banner>
    <p v-if="error" class="text-meta text-destructive" role="alert">{{ error }}</p>
  </li>
</template>
