<script setup lang="ts">
/**
 * Settings mirror: Codex accounts, laid out like the desktop's section.
 * Login, rename and removing accounts open a profile on the Host, so they
 * stay desktop-only. Setting the default and auto-balance are web-editable.
 * Hidden when the Host lacks the `codex_accounts` feature flag.
 */
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Lock, ShieldAlert, Star, Terminal } from 'lucide-vue-next'
import { Banner, Button, Card, ToggleSwitch } from '@/components/ui'
import type { SettingsSnapshotSource } from '../../sources/settingsSnapshot'

const props = defineProps<{ source: SettingsSnapshotSource }>()

const { t } = useI18n()

const snap = computed(() => props.source.snapshot.value)
const accounts = computed(() => snap.value?.codex_accounts ?? [])

/** Optimistic copies of the two editable fields; rolled back on a refusal. */
const defaultId = ref<string>('')
const autoBalance = ref(false)

watch(
  snap,
  (s) => {
    if (!s) return
    defaultId.value = s.codex_accounts.find((a) => a.is_default)?.id ?? ''
    autoBalance.value = s.codex_auto_balance
  },
  { immediate: true },
)

async function setDefault(id: string): Promise<void> {
  const prev = defaultId.value
  defaultId.value = id
  const ok = await props.source.setDefaultCodexAccount(id)
  if (!ok) defaultId.value = prev
  else props.source.load()
}

async function toggleAutoBalance(): Promise<void> {
  const prev = autoBalance.value
  autoBalance.value = !prev
  const ok = await props.source.setCodexAutoBalance(!prev)
  if (!ok) autoBalance.value = prev
  else props.source.load()
}
</script>

<template>
  <Card body-class="p-4 space-y-4" data-settings-card="codex">
    <template #header>
      <Terminal class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('settings.codex.title') }}</span>
    </template>

    <p class="text-meta text-muted-foreground leading-relaxed">
      {{ t('settings.codex.intro') }}
    </p>

    <Banner :icon="ShieldAlert" class="leading-relaxed">
      <span class="text-muted-foreground">{{ t('settings.codex.securityNote') }}</span>
    </Banner>

    <!-- Account list -->
    <div v-if="accounts.length" class="space-y-2">
      <div
        v-for="acc in accounts"
        :key="acc.id"
        class="border border-border rounded-md p-3 space-y-2"
        :data-codex-account="acc.id"
      >
        <div class="flex items-center justify-between gap-2">
          <div class="min-w-0">
            <div class="flex items-center gap-1.5">
              <span class="text-sm font-medium truncate">{{ acc.label }}</span>
              <span
                v-if="acc.id === defaultId"
                class="inline-flex items-center gap-0.5 text-2xs text-primary font-medium"
              >
                <Star class="h-2.5 w-2.5" :stroke-width="2" fill="currentColor" />
                {{ t('settings.codex.default') }}
              </span>
            </div>
            <div v-if="acc.usage_pct != null" class="text-meta text-muted-foreground truncate">
              {{ t('remoteDesktop.settings.codexUsage', { percent: Math.round(acc.usage_pct) }) }}
            </div>
          </div>
          <div class="flex items-center gap-1 shrink-0">
            <Button
              v-if="acc.id !== defaultId"
              variant="ghost"
              size="icon-sm"
              :title="t('settings.codex.setDefault')"
              :aria-label="t('settings.codex.setDefault')"
              data-set-default
              @click="setDefault(acc.id)"
            >
              <Star class="h-3.5 w-3.5" :stroke-width="1.75" />
            </Button>
          </div>
        </div>
      </div>
    </div>

    <!-- Auto-balance default across accounts (desktop: only with 2+ accounts) -->
    <div v-if="accounts.length > 1" class="border-t border-border/60 pt-3 space-y-3">
      <div class="flex items-start justify-between gap-3">
        <div class="min-w-0">
          <div class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.codex.balance.title') }}</div>
          <p class="text-meta text-muted-foreground leading-relaxed mt-0.5">{{ t('settings.codex.balance.hint') }}</p>
        </div>
        <ToggleSwitch
          size="md"
          :checked="autoBalance"
          :label="t('settings.codex.balance.title')"
          data-setting="codex_auto_balance"
          @toggle="toggleAutoBalance"
        />
      </div>
    </div>

    <!-- Add account: opens a terminal login on the Host, so only on the desktop -->
    <div class="border-t border-border/60 pt-3 space-y-2">
      <div class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.codex.addAccount') }}</div>
      <p class="flex items-start gap-1.5 text-meta text-muted-foreground leading-relaxed">
        <Lock class="mt-0.5 h-3 w-3 shrink-0" :stroke-width="1.75" />
        <span>{{ t('remoteDesktop.settings.accountsOnDesktop') }}</span>
      </p>
    </div>
  </Card>
</template>
