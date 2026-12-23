<script setup lang="ts">
/**
 * Settings mirror: one provider's linked accounts (GitHub, GitLab, AWS, Azure,
 * Cloudflare, Google), laid out like the desktop's section (views/SettingsView.vue): the
 * intro, the isolation warning, one bordered row per account, then the "Add
 * account" block. Labels / usernames only — no secrets; adding, editing,
 * validating and removing accounts stay on the desktop (they handle tokens).
 */
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { CheckCircle2, Cloud, CloudCog, CloudLightning, Github, Gitlab, HardDrive, Lock, ShieldAlert } from 'lucide-vue-next'
import { Banner, Card } from '@/components/ui'
import type { SettingsAccountInfo } from '../../../protocol'

export type AccountProvider = 'github' | 'gitlab' | 'aws' | 'azure' | 'cloudflare' | 'google'

const props = defineProps<{
  provider: AccountProvider
  accounts: SettingsAccountInfo[]
}>()

const { t } = useI18n()

const ICONS = { github: Github, gitlab: Gitlab, aws: Cloud, azure: CloudCog, cloudflare: CloudLightning, google: HardDrive }
const icon = computed(() => ICONS[props.provider])
/** The desktop's isolation warning under the intro. Google's banner is about
 * pasting an OAuth client into the form below it, which the web has not. */
const warningKey = computed(() =>
  props.provider === 'google' ? null : `settings.${props.provider}.isolationWarning`,
)
/** The desktop's heading over the add form. */
const addKey = computed(() => {
  if (props.provider === 'google') {
    return props.accounts.length ? 'settings.google.addAnother' : 'settings.google.connectAccount'
  }
  return 'settings.github.addAccount'
})

function detail(a: SettingsAccountInfo): string {
  if (!a.detail) return ''
  return props.provider === 'github' && !a.detail.startsWith('@') ? `@${a.detail}` : a.detail
}
</script>

<template>
  <Card body-class="p-4 space-y-4" :data-settings-card="provider">
    <template #header>
      <component :is="icon" class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t(`settings.${provider}.title`) }}</span>
    </template>

    <p class="text-meta text-muted-foreground leading-relaxed">
      {{ t(`settings.${provider}.intro`) }}
    </p>

    <Banner v-if="warningKey" :icon="ShieldAlert" class="leading-relaxed">
      <span class="text-muted-foreground">{{ t(warningKey) }}</span>
    </Banner>

    <!-- Account list (same rows as the desktop, without the token actions) -->
    <div v-if="accounts.length" class="space-y-2">
      <div
        v-for="acc in accounts"
        :key="acc.id"
        class="border border-border rounded-md p-3 space-y-2"
        :data-account="acc.id"
      >
        <div class="min-w-0">
          <div class="text-sm font-medium truncate flex items-center gap-1.5">
            <CheckCircle2 v-if="provider === 'google'" class="h-3.5 w-3.5 text-success" :stroke-width="1.75" />
            {{ acc.label }}
            <span
              v-if="acc.is_default"
              class="text-2xs font-medium text-primary border border-primary/40 rounded px-1"
            >{{ t('settings.google.default') }}</span>
          </div>
          <div v-if="detail(acc)" class="text-meta text-muted-foreground truncate">{{ detail(acc) }}</div>
        </div>
      </div>
    </div>

    <!-- Add account: a token / login flow on the Host, so only on the desktop -->
    <div class="border-t border-border/60 pt-3 space-y-2">
      <div class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t(addKey) }}</div>
      <p class="flex items-start gap-1.5 text-meta text-muted-foreground leading-relaxed">
        <Lock class="mt-0.5 h-3 w-3 shrink-0" :stroke-width="1.75" />
        <span>{{ t('remoteDesktop.settings.accountsOnDesktop') }}</span>
      </p>
    </div>
  </Card>
</template>
