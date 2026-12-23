<script setup lang="ts">
// Accounts / servers / cloud this session can use: one bare icon + count per
// kind in the session header (details on hover), the grouped list on click.
import { useI18n } from 'vue-i18n'
import { Cloud, CloudCog, CloudLightning, HardDrive } from 'lucide-vue-next'
import { DropdownMenu } from '@/components/ui'
import type { RunAccountBadge, RunAwsChip, RunAzureChip, RunCloudflareChip, RunServerChip, RunServerTone } from './types'

defineProps<{
  accounts: readonly RunAccountBadge[]
  servers: readonly RunServerChip[]
  serversTone: RunServerTone
  serversTitle: string
  aws: RunAwsChip | null
  azure: RunAzureChip | null
  cloudflare?: RunCloudflareChip | null
}>()

const { t } = useI18n()

// Icon tint per badge tone, for the rows of the menu.
const TONE_TEXT: Record<string, string> = {
  info: 'text-info',
  warning: 'text-warning',
  success: 'text-success',
  error: 'text-destructive',
  neutral: 'text-muted-foreground',
  primary: 'text-primary',
}

// Status dot of the VPS group in the header.
const TONE_DOT: Record<RunServerTone, string> = {
  success: 'bg-success',
  error: 'bg-destructive',
  neutral: 'bg-muted-foreground/50',
}
</script>

<template>
  <DropdownMenu align="left" class="min-w-0 shrink-0">
    <template #trigger="{ open }">
      <button
        type="button"
        class="inline-flex h-6 cursor-pointer items-center gap-2.5 rounded-md px-1.5 text-meta font-medium tabular-nums text-muted-foreground transition-colors hover:bg-accent/60 hover:text-foreground"
        :class="open && 'bg-accent/60 text-foreground'"
        :title="t('run.accountsSummaryTitle')"
        :aria-label="t('run.accountsSummaryTitle')"
        :aria-expanded="open"
        aria-haspopup="true"
      >
        <span v-for="acc in accounts" :key="acc.key" class="inline-flex items-center gap-1" :title="acc.title">
          <component :is="acc.icon" class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ acc.count }}
        </span>
        <span v-if="servers.length" class="inline-flex items-center gap-1" :title="serversTitle">
          <HardDrive class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ servers.length }}
          <span class="h-1.5 w-1.5 rounded-full" :class="TONE_DOT[serversTone]" aria-hidden="true" />
        </span>
        <span v-if="aws" class="inline-flex items-center gap-1" :title="aws.title">
          <Cloud class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ aws.count }}
        </span>
        <span v-if="azure" class="inline-flex items-center gap-1" :title="azure.title">
          <CloudCog class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ azure.count }}
        </span>
        <span v-if="cloudflare" class="inline-flex items-center gap-1" :title="cloudflare.title">
          <CloudLightning class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ cloudflare.count }}
        </span>
      </button>
    </template>
    <div class="w-72 max-w-[calc(100vw-2rem)] text-xs">
      <template v-if="accounts.length">
        <p class="px-2.5 pb-0.5 pt-1.5 text-2xs font-semibold uppercase tracking-wider text-muted-foreground">{{ t('run.accountsGroupGit') }}</p>
        <div
          v-for="acc in accounts"
          :key="acc.key"
          class="flex items-center gap-2 rounded px-2.5 py-1.5"
          :title="acc.title"
        >
          <component :is="acc.icon" class="h-3.5 w-3.5 shrink-0" :class="TONE_TEXT[acc.tone]" :stroke-width="1.75" />
          <span class="min-w-0 truncate font-mono text-popover-foreground">{{ acc.username }}</span>
          <span v-if="acc.tag" class="ml-auto shrink-0 text-2xs uppercase tracking-wide text-muted-foreground">{{ acc.tag }}</span>
        </div>
      </template>
      <template v-if="servers.length">
        <p class="px-2.5 pb-0.5 pt-1.5 text-2xs font-semibold uppercase tracking-wider text-muted-foreground">{{ t('run.accountsGroupVps') }}</p>
        <div
          v-for="chip in servers"
          :key="chip.key"
          class="flex items-center gap-2 rounded px-2.5 py-1.5"
          :title="chip.title"
        >
          <HardDrive class="h-3.5 w-3.5 shrink-0" :class="TONE_TEXT[chip.tone]" :stroke-width="1.75" />
          <span class="min-w-0 truncate text-popover-foreground">{{ chip.label }}</span>
          <span class="ml-auto min-w-0 truncate font-mono text-meta text-muted-foreground">{{ chip.host }}</span>
        </div>
      </template>
      <template v-if="aws || azure || cloudflare">
        <p class="px-2.5 pb-0.5 pt-1.5 text-2xs font-semibold uppercase tracking-wider text-muted-foreground">{{ t('run.accountsGroupCloud') }}</p>
        <div v-if="aws" class="flex items-center gap-2 rounded px-2.5 py-1.5" :title="aws.title">
          <Cloud class="h-3.5 w-3.5 shrink-0 text-primary" :stroke-width="1.75" />
          <span class="min-w-0 truncate text-popover-foreground">AWS {{ aws.label }}</span>
          <span class="ml-auto min-w-0 truncate font-mono text-meta text-muted-foreground">{{ aws.region }}</span>
          <span v-if="aws.tag" class="shrink-0 text-2xs uppercase tracking-wide text-muted-foreground">{{ aws.tag }}</span>
        </div>
        <div v-if="azure" class="flex items-center gap-2 rounded px-2.5 py-1.5" :title="azure.title">
          <CloudCog class="h-3.5 w-3.5 shrink-0 text-primary" :stroke-width="1.75" />
          <span class="min-w-0 truncate text-popover-foreground">Azure {{ azure.label }}</span>
          <span v-if="azure.subscription" class="ml-auto min-w-0 truncate text-meta text-muted-foreground">{{ azure.subscription }}</span>
          <span v-if="azure.tag" class="shrink-0 text-2xs uppercase tracking-wide text-muted-foreground">{{ azure.tag }}</span>
        </div>
        <div v-if="cloudflare" class="flex items-center gap-2 rounded px-2.5 py-1.5" :title="cloudflare.title">
          <CloudLightning class="h-3.5 w-3.5 shrink-0 text-primary" :stroke-width="1.75" />
          <span class="min-w-0 truncate text-popover-foreground">Cloudflare {{ cloudflare.label }}</span>
          <span v-if="cloudflare.cfAccount" class="ml-auto min-w-0 truncate text-meta text-muted-foreground">{{ cloudflare.cfAccount }}</span>
          <span v-if="cloudflare.tag" class="shrink-0 text-2xs uppercase tracking-wide text-muted-foreground">{{ cloudflare.tag }}</span>
        </div>
      </template>
    </div>
  </DropdownMenu>
</template>
