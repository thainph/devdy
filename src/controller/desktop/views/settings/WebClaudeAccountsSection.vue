<script setup lang="ts">
/**
 * Settings mirror: Claude accounts — list with usage bars, default account
 * selector, and auto-balance toggle. The list is read-only; default account
 * and auto-balance are web-editable (they send new host actions).
 */
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { UserCircle } from 'lucide-vue-next'
import { AppSelect, Card, ToggleSwitch } from '@/components/ui'
import type { SettingsSnapshotSource } from '../../sources/settingsSnapshot'

const props = defineProps<{ source: SettingsSnapshotSource }>()

const { t } = useI18n()

const snap = computed(() => props.source.snapshot.value)
const accounts = computed(() => snap.value?.claude_accounts ?? [])

const defaultId = ref<string>('')
const autoBalance = ref(false)

// Sync from snapshot when it arrives or changes.
watch(
  snap,
  (s) => {
    if (!s) return
    const def = s.claude_accounts.find((a) => a.is_default)
    defaultId.value = def?.id ?? ''
    autoBalance.value = s.claude_auto_balance
  },
  { immediate: true },
)

const accountOptions = computed(() =>
  accounts.value.map((a) => ({ value: a.id, label: a.label })),
)

async function onDefaultChange(id: string): Promise<void> {
  const prev = defaultId.value
  defaultId.value = id
  const ok = await props.source.setDefaultClaudeAccount(id)
  if (!ok) defaultId.value = prev
  else props.source.load()
}

async function onAutoBalanceToggle(): Promise<void> {
  const prev = autoBalance.value
  const next = !prev
  autoBalance.value = next
  const ok = await props.source.setClaudeAutoBalance(next)
  if (!ok) autoBalance.value = prev
  else props.source.load()
}
</script>

<template>
  <Card body-class="p-4 space-y-4" data-settings-card="claude">
    <template #header>
      <UserCircle class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('settings.sections.claude') }}</span>
    </template>

    <!-- Account list -->
    <div class="space-y-2">
      <div class="text-meta font-semibold uppercase tracking-wider text-muted-foreground">
        {{ t('remoteDesktop.settings.claudeAccounts') }}
      </div>
      <div v-if="accounts.length === 0" class="text-meta text-muted-foreground">
        {{ t('remoteDesktop.settings.accountsNone') }}
      </div>
      <ul v-else class="divide-y divide-border/60 overflow-hidden rounded-lg border border-border">
        <li
          v-for="acct in accounts"
          :key="acct.id"
          class="flex items-center gap-3 px-3 py-2.5"
          :data-claude-account="acct.id"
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
            <!-- Usage bar -->
            <div v-if="acct.usage_pct != null" class="mt-1 flex items-center gap-2">
              <div class="h-1.5 flex-1 overflow-hidden rounded-full bg-muted">
                <div
                  class="h-full rounded-full bg-primary transition-all"
                  :style="{ width: `${Math.min(acct.usage_pct, 100)}%` }"
                />
              </div>
              <span class="text-meta text-muted-foreground tabular-nums">{{ Math.round(acct.usage_pct) }}%</span>
            </div>
          </div>
        </li>
      </ul>
    </div>

    <div class="h-px bg-border" />

    <!-- Default account selector -->
    <div class="space-y-1.5" v-if="accountOptions.length > 0">
      <label class="text-meta font-medium uppercase tracking-wider text-muted-foreground">
        {{ t('remoteDesktop.settings.claudeDefaultAccount') }}
      </label>
      <AppSelect
        size="sm"
        :model-value="defaultId"
        :options="accountOptions"
        data-setting="default_claude_account"
        @update:model-value="(v: string) => onDefaultChange(v)"
      />
    </div>

    <!-- Auto-balance toggle -->
    <div class="flex items-start justify-between gap-3">
      <div class="min-w-0">
        <div class="text-meta font-medium uppercase tracking-wider text-muted-foreground">
          {{ t('remoteDesktop.settings.claudeAutoBalance') }}
        </div>
        <p class="mt-0.5 text-meta leading-relaxed text-muted-foreground">
          {{ t('remoteDesktop.settings.claudeAutoBalanceHint') }}
        </p>
      </div>
      <ToggleSwitch
        size="md"
        :checked="autoBalance"
        :label="t('remoteDesktop.settings.claudeAutoBalance')"
        data-setting="claude_auto_balance"
        @toggle="onAutoBalanceToggle"
      />
    </div>
  </Card>
</template>
