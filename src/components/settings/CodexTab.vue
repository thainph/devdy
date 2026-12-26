<script setup lang="ts">
// Settings → Codex accounts (browser / device-code login) and the
// auto-balancer; its settings are SettingsView's form (useSettingsForm).
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { openUrl } from '@tauri-apps/plugin-opener'
import { useI18n } from 'vue-i18n'
import {
  ShieldAlert, Trash2, Plus, Pencil, Terminal, LogIn, Star, ArrowRightLeft, Copy, Timer,
} from 'lucide-vue-next'
import { Badge, Banner, Button, Input, Card, ToggleSwitch } from '@/components/ui'
import AccountBalanceScores from '@/components/settings/AccountBalanceScores.vue'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'
import { useCodexAccountsStore, type CodexValidation } from '@/stores/codexAccounts'
import { codexStatusTone, codexPlanLabel, codexErrorCode, codexDeviceSecsLeft, formatSecsAsMMSS } from '@/lib/codexAccounts'
import { useBudgetStore } from '@/stores/budget'
import { useSettingsForm } from './settingsForm'

const { t } = useI18n()
const { confirm } = useConfirm()
const { toast } = useToast()
const budget = useBudgetStore()
const { settings, loading } = useSettingsForm()

// --- Codex accounts ---
const codexStore = useCodexAccountsStore()
const codexNewLabel = ref('')
const codexAdding = ref(false)
const codexAddError = ref<string | null>(null)
const codexEditing = ref<string | null>(null)
const codexEditLabel = ref<Record<string, string>>({})
const codexBusyAccount = ref<string | null>(null)
const codexAccountError = ref<Record<string, string>>({})
const codexValidations = ref<Record<string, CodexValidation>>({})

// Login flow state per account
const codexLoginWaiting = ref<Record<string, boolean>>({})
const codexLoginMethod = ref<Record<string, 'browser' | 'device'>>({})
const codexLoginUrl = ref<Record<string, string>>({})
interface CodexDeviceInfo { verificationUrl: string; userCode: string; expiresAt: string }
const codexDeviceInfo = ref<Record<string, CodexDeviceInfo>>({})
// Live countdown per account (seconds left)
const codexDeviceSecsLeftMap = ref<Record<string, number | null>>({})
// Attempt counter per account: incremented each startCodexLogin call so the
// finally/listener of an old attempt doesn't clobber state of a newer one.
const codexLoginAttemptNum = ref<Record<string, number>>({})
let codexCountdownTimer: ReturnType<typeof setInterval> | null = null
let unlistenCodexLoginUrl: UnlistenFn | null = null
let unlistenCodexLoginDevice: UnlistenFn | null = null
let unlistenCodexLoginFinished: UnlistenFn | null = null

const codexBalanceRecommendedLabel = computed(() => {
  const id = codexStore.balance?.recommended_id
  return codexStore.accounts.find((a) => a.id === id)?.label ?? ''
})
const showCodexBalanceSuggestion = computed(() => {
  const b = codexStore.balance
  return !!b && b.should_swap && !!b.recommended_id && b.recommended_id !== b.current_default_id
})

watch(
  () => [
    settings.value.codex_auto_balance,
    settings.value.codex_auto_balance_swap_threshold_pct,
    settings.value.codex_auto_balance_min_swap_minutes,
  ],
  () => {
    if (loading.value) return
    setTimeout(() => codexStore.fetchBalance(), 700)
  },
)

function tickCodexCountdown() {
  for (const id of Object.keys(codexDeviceInfo.value)) {
    codexDeviceSecsLeftMap.value[id] = codexDeviceSecsLeft(codexDeviceInfo.value[id]?.expiresAt)
  }
}

async function handleAddCodexAccount() {
  const label = codexNewLabel.value.trim()
  if (!label) return
  codexAdding.value = true
  codexAddError.value = null
  try {
    const acc = await codexStore.create(label)
    codexNewLabel.value = ''
    toast.success(t('settings.codex.accountAdded'))
    void startCodexLogin(acc.id, 'browser')
  } catch (e) {
    codexAddError.value = String(e)
  } finally {
    codexAdding.value = false
  }
}

function startCodexEdit(acc: { id: string; label: string }) {
  codexEditing.value = acc.id
  codexEditLabel.value[acc.id] = acc.label
}

async function handleSaveCodexEdit(id: string) {
  codexBusyAccount.value = id
  codexAccountError.value[id] = ''
  try {
    await codexStore.rename(id, codexEditLabel.value[id]?.trim() || '')
    codexEditing.value = null
    toast.success(t('settings.github.accountUpdated'))
  } catch (e) {
    codexAccountError.value[id] = String(e)
  } finally {
    codexBusyAccount.value = null
  }
}

async function startCodexLogin(id: string, method: 'browser' | 'device') {
  // Increment attempt counter so this call's finally/listeners don't interfere
  // with a newer call (e.g. switching browser→device cancels the browser attempt
  // on the backend, but its finally must not clear the device attempt's state).
  codexLoginAttemptNum.value[id] = (codexLoginAttemptNum.value[id] ?? 0) + 1
  const myAttempt = codexLoginAttemptNum.value[id]

  codexAccountError.value[id] = ''
  delete codexValidations.value[id]
  codexLoginWaiting.value[id] = true
  codexLoginMethod.value[id] = method
  if (method === 'browser') {
    delete codexDeviceInfo.value[id]
    delete codexDeviceSecsLeftMap.value[id]
    toast.info(t('settings.codex.loginBrowserStarted'))
  }
  try {
    const result = await codexStore.login(id, method)
    codexValidations.value[id] = result
    if (result.logged_in) toast.success(t('settings.codex.loginDetected', { email: result.email ?? '' }))
  } catch (e) {
    const msg = String(e)
    const code = codexErrorCode(msg)
    if (code && t(`settings.codex.loginError.${code}`) !== `settings.codex.loginError.${code}`) {
      codexAccountError.value[id] = t(`settings.codex.loginError.${code}`)
    } else if (!msg.includes('cancelled') && !msg.includes('codex_login_cancelled')) {
      codexAccountError.value[id] = msg
    }
  } finally {
    // Only clear state if no newer attempt has started for this account.
    if (codexLoginAttemptNum.value[id] === myAttempt) {
      delete codexLoginWaiting.value[id]
      delete codexLoginMethod.value[id]
      delete codexLoginUrl.value[id]
      delete codexDeviceInfo.value[id]
      delete codexDeviceSecsLeftMap.value[id]
    }
  }
}

function handleCodexLogin(id: string) { void startCodexLogin(id, 'browser') }
function handleCodexDeviceLogin(id: string) { void startCodexLogin(id, 'device') }
function handleCodexSwitchToBrowser(id: string) { void startCodexLogin(id, 'browser') }
function handleCancelCodexLogin(id: string) { void codexStore.cancelLogin(id).catch(() => {}) }

function openCodexLoginUrl(id: string) {
  const url = codexLoginUrl.value[id]
  if (url) void openUrl(url).catch(() => {})
}

async function copyToClipboard(text: string) {
  try { await navigator.clipboard.writeText(text) } catch { /* best-effort */ }
}

async function handleValidateCodex(id: string) {
  codexBusyAccount.value = id
  codexAccountError.value[id] = ''
  delete codexValidations.value[id]
  try {
    codexValidations.value[id] = await codexStore.validate(id)
  } catch (e) {
    codexAccountError.value[id] = String(e)
  } finally {
    codexBusyAccount.value = null
  }
}

async function handleSetDefaultCodex(id: string) {
  try {
    await codexStore.setDefault(id)
    budget.refresh()
  } catch (e) {
    const msg = String(e)
    const code = codexErrorCode(msg)
    if (code && t(`settings.codex.loginError.${code}`) !== `settings.codex.loginError.${code}`) {
      toast.error(t(`settings.codex.loginError.${code}`))
    } else {
      toast.error(msg)
    }
  }
}

async function handleDeleteCodexAccount(id: string) {
  if (!(await confirm({
    title: t('settings.codex.deleteTitle'),
    message: t('settings.codex.deleteMessage'),
    confirmLabel: t('common.delete'),
  }))) return
  try {
    await codexStore.remove(id)
    toast.success(t('settings.github.accountDeleted'))
  } catch (e) {
    toast.error(String(e))
  }
}

onMounted(async () => {
  unlistenCodexLoginUrl = await listen<{ accountId: string; url: string }>('codex_login_url', (e) => {
    if (codexLoginWaiting.value[e.payload.accountId]) {
      codexLoginUrl.value[e.payload.accountId] = e.payload.url
      codexLoginMethod.value[e.payload.accountId] = 'browser'
    }
  })
  unlistenCodexLoginDevice = await listen<{ accountId: string; verificationUrl: string; userCode: string; expiresAt: string }>('codex_login_device', (e) => {
    if (codexLoginWaiting.value[e.payload.accountId]) {
      codexDeviceInfo.value[e.payload.accountId] = {
        verificationUrl: e.payload.verificationUrl,
        userCode: e.payload.userCode,
        expiresAt: e.payload.expiresAt,
      }
      codexLoginMethod.value[e.payload.accountId] = 'device'
      codexDeviceSecsLeftMap.value[e.payload.accountId] = codexDeviceSecsLeft(e.payload.expiresAt)
      if (!codexCountdownTimer) {
        codexCountdownTimer = setInterval(tickCodexCountdown, 1_000)
      }
    }
  })
  unlistenCodexLoginFinished = await listen<{ accountId: string; outcome: string }>('codex_login_finished', (e) => {
    // Skip device-info cleanup when a newer attempt is still running for this
    // account (this 'finished' is for the cancelled old attempt, not the new one).
    if (codexLoginWaiting.value[e.payload.accountId]) return
    delete codexDeviceInfo.value[e.payload.accountId]
    delete codexDeviceSecsLeftMap.value[e.payload.accountId]
  })
})

onUnmounted(() => {
  if (unlistenCodexLoginUrl) unlistenCodexLoginUrl()
  if (unlistenCodexLoginDevice) unlistenCodexLoginDevice()
  if (unlistenCodexLoginFinished) unlistenCodexLoginFinished()
  if (codexCountdownTimer) { clearInterval(codexCountdownTimer); codexCountdownTimer = null }
  // Don't leave background Codex login processes running.
  for (const id of Object.keys(codexLoginWaiting.value)) void codexStore.cancelLogin(id).catch(() => {})
})
</script>

<template>
  <Card body-class="p-4 space-y-4">
    <template #header>
      <Terminal class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('settings.codex.title') }}</span>
    </template>
      <p class="text-meta text-muted-foreground leading-relaxed">
        {{ t('settings.codex.intro') }}
      </p>

      <Banner :icon="ShieldAlert" class="leading-relaxed">
        <span class="text-muted-foreground">
          {{ t('settings.codex.securityNote') }}
        </span>
      </Banner>

      <!-- Empty state: no managed accounts yet -->
      <div
        v-if="!codexStore.accounts.length"
        class="rounded-md border border-dashed border-border p-5 text-center text-meta text-muted-foreground"
      >
        {{ t('settings.codex.emptyState') }}
      </div>

      <!-- Account list -->
      <div v-if="codexStore.accounts.length" class="space-y-2">
        <div
          v-for="acc in codexStore.accounts"
          :key="acc.id"
          class="border border-border rounded-md p-3 space-y-2"
        >
          <template v-if="codexEditing !== acc.id">
            <div class="flex items-center justify-between gap-2">
              <div class="min-w-0">
                <div class="flex items-center gap-1.5 flex-wrap">
                  <span class="text-sm font-medium truncate">{{ acc.label }}</span>
                  <span
                    v-if="acc.is_default"
                    class="inline-flex items-center gap-0.5 text-2xs text-primary font-medium"
                  >
                    <Star class="h-2.5 w-2.5" :stroke-width="2" fill="currentColor" />
                    {{ t('settings.codex.default') }}
                  </span>
                  <Badge
                    v-if="acc.plan_type"
                    size="sm"
                    :tone="acc.is_default ? 'primary' : 'neutral'"
                  >{{ codexPlanLabel(acc.plan_type) }}</Badge>
                </div>
                <div class="text-meta truncate" :class="codexStatusTone(acc.status)">
                  {{ t(`settings.codex.status.${acc.status}`) }}
                  <span v-if="codexLoginWaiting[acc.id]" class="text-muted-foreground"> · {{ t('settings.codex.waitingLogin') }}</span>
                  <span v-if="acc.email" class="text-muted-foreground"> · {{ acc.email }}</span>
                  <span
                    v-if="codexStore.budgets[acc.id]?.source === 'plan'"
                    class="text-muted-foreground"
                    :class="{
                      'text-warning': codexStore.budgets[acc.id]?.is_warning,
                      'text-destructive': codexStore.budgets[acc.id]?.is_over,
                    }"
                  >
                    · {{ t('settings.codex.usagePercent', {
                      percent: codexStore.budgets[acc.id].percent,
                      period: t(`settings.codex.period.${codexStore.budgets[acc.id].period}`),
                    }) }}
                  </span>
                </div>
              </div>
              <div class="flex items-center gap-1 shrink-0">
                <Button
                  variant="outline"
                  size="xs"
                  :disabled="codexBusyAccount === acc.id"
                  @click="handleValidateCodex(acc.id)"
                >
                  {{ codexBusyAccount === acc.id ? '…' : t('settings.codex.validate') }}
                </Button>
                <Button
                  v-if="codexLoginWaiting[acc.id]"
                  variant="outline"
                  size="xs"
                  @click="handleCancelCodexLogin(acc.id)"
                >
                  {{ t('common.cancel') }}
                </Button>
                <Button
                  v-else-if="acc.status !== 'ready'"
                  variant="outline"
                  size="xs"
                  @click="handleCodexLogin(acc.id)"
                >
                  <LogIn class="h-3 w-3" :stroke-width="1.75" />
                  {{ t('settings.codex.login') }}
                </Button>
                <Button
                  v-if="!acc.is_default"
                  variant="ghost"
                  size="icon-sm"
                  :title="t('settings.codex.setDefault')"
                  :aria-label="t('settings.codex.setDefault')"
                  @click="handleSetDefaultCodex(acc.id)"
                >
                  <Star class="h-3.5 w-3.5" :stroke-width="1.75" />
                </Button>
                <Button
                  variant="ghost"
                  size="icon-sm"
                  :title="t('common.edit')"
                  :aria-label="t('common.edit')"
                  @click="startCodexEdit(acc)"
                >
                  <Pencil class="h-3.5 w-3.5" :stroke-width="1.75" />
                </Button>
                <Button
                  variant="destructive-ghost"
                  size="icon-sm"
                  :title="t('common.delete')"
                  :aria-label="t('common.delete')"
                  @click="handleDeleteCodexAccount(acc.id)"
                >
                  <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
                </Button>
              </div>
            </div>

            <!-- Login waiting box -->
            <div
              v-if="codexLoginWaiting[acc.id]"
              class="p-2 bg-muted/40 border border-border rounded-md text-meta space-y-1.5"
            >
              <!-- Browser flow -->
              <template v-if="codexLoginMethod[acc.id] !== 'device'">
                <p class="text-muted-foreground">{{ t('settings.codex.loginWaitingHint') }}</p>
                <div class="space-y-1">
                  <button
                    v-if="codexLoginUrl[acc.id]"
                    type="button"
                    class="text-primary hover:underline block"
                    @click="openCodexLoginUrl(acc.id)"
                  >
                    {{ t('settings.codex.loginManualLink') }}
                  </button>
                  <button
                    type="button"
                    class="text-primary hover:underline block"
                    @click="handleCodexDeviceLogin(acc.id)"
                  >
                    {{ t('settings.codex.loginSwitchToDevice') }}
                  </button>
                </div>
              </template>

              <!-- Device code flow -->
              <template v-else-if="codexDeviceInfo[acc.id]">
                <p class="text-muted-foreground">{{ t('settings.codex.loginDeviceHint') }}</p>
                <div class="space-y-1.5">
                  <div class="flex items-center gap-1.5">
                    <code class="flex-1 font-mono text-xs bg-muted rounded px-2 py-1 break-all">{{ codexDeviceInfo[acc.id].verificationUrl }}</code>
                    <Button size="icon-sm" variant="ghost" :title="t('settings.codex.loginCopyUrl')" @click="copyToClipboard(codexDeviceInfo[acc.id].verificationUrl)">
                      <Copy class="h-3 w-3" :stroke-width="1.75" />
                    </Button>
                  </div>
                  <div class="font-mono text-xl font-bold tracking-widest text-center py-2">{{ codexDeviceInfo[acc.id].userCode }}</div>
                  <div class="flex items-center justify-between gap-2 text-muted-foreground text-xs">
                    <span v-if="codexDeviceSecsLeftMap[acc.id] != null">
                      <Timer class="inline h-3 w-3 mr-0.5" :stroke-width="1.75" />
                      {{ t('settings.codex.loginDeviceExpires', { time: formatSecsAsMMSS(codexDeviceSecsLeftMap[acc.id]!) }) }}
                    </span>
                    <button
                      type="button"
                      class="text-primary hover:underline"
                      @click="handleCodexSwitchToBrowser(acc.id)"
                    >
                      {{ t('settings.codex.loginSwitchToBrowser') }}
                    </button>
                  </div>
                  <Button size="xs" variant="outline" class="w-fit mx-auto" @click="copyToClipboard(codexDeviceInfo[acc.id].userCode)">
                    <Copy class="h-3 w-3" :stroke-width="1.75" />
                    {{ t('settings.codex.loginCopyCode') }}
                  </Button>
                </div>
              </template>

              <!-- Device waiting but no info yet -->
              <template v-else>
                <p class="text-muted-foreground">{{ t('settings.codex.loginWaitingHint') }}</p>
              </template>
            </div>

            <Banner
              v-else-if="codexValidations[acc.id]?.logged_in"
              tone="success"
            >
              <div class="font-medium text-success">{{ t('settings.codex.validReady') }}</div>
              <p v-if="codexValidations[acc.id].email" class="text-muted-foreground mt-1 truncate">
                {{ codexValidations[acc.id].email }}
                <span v-if="codexValidations[acc.id].plan_type"> · {{ codexPlanLabel(codexValidations[acc.id].plan_type) }}</span>
              </p>
            </Banner>
            <Banner
              v-else-if="codexValidations[acc.id]"
              tone="warning"
            >
              <span>{{ t('settings.codex.validNeedsLogin') }}</span>
            </Banner>
          </template>

          <template v-else>
            <Input
              v-model="codexEditLabel[acc.id]"
              size="sm"
              :placeholder="t('settings.codex.labelPlaceholder')"
              @keyup.enter="handleSaveCodexEdit(acc.id)"
            />
            <div class="flex items-center gap-2">
              <Button
                :disabled="!codexEditLabel[acc.id]?.trim() || codexBusyAccount === acc.id"
                @click="handleSaveCodexEdit(acc.id)"
              >
                {{ codexBusyAccount === acc.id ? t('settings.aws.saving') : t('common.save') }}
              </Button>
              <Button variant="outline" @click="codexEditing = null">{{ t('common.cancel') }}</Button>
            </div>
          </template>

          <p v-if="codexAccountError[acc.id]" class="text-meta text-destructive">{{ codexAccountError[acc.id] }}</p>
        </div>
      </div>

      <!-- Auto-balance (only when ≥2 accounts) -->
      <div v-if="codexStore.accounts.length > 1" class="border-t border-border/60 pt-3 space-y-3">
        <div class="flex items-start justify-between gap-3">
          <div class="min-w-0">
            <div class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.codex.balance.title') }}</div>
            <p class="text-meta text-muted-foreground leading-relaxed mt-0.5">{{ t('settings.codex.balance.hint') }}</p>
          </div>
          <ToggleSwitch
            size="md"
            :checked="settings.codex_auto_balance !== 'false'"
            :label="t('settings.codex.balance.title')"
            @toggle="settings.codex_auto_balance = settings.codex_auto_balance === 'false' ? 'true' : 'false'"
          />
        </div>

        <div v-if="settings.codex_auto_balance !== 'false'" class="grid grid-cols-2 gap-3">
          <div class="space-y-1">
            <label class="text-meta text-muted-foreground">{{ t('settings.codex.balance.cooldown') }}</label>
            <Input v-model="settings.codex_auto_balance_min_swap_minutes" type="number" min="0" max="1440" placeholder="10" />
          </div>
          <div class="space-y-1">
            <label class="text-meta text-muted-foreground">{{ t('settings.codex.balance.threshold') }}</label>
            <Input v-model="settings.codex_auto_balance_swap_threshold_pct" type="number" min="0" max="100" placeholder="10" />
          </div>
        </div>

        <AccountBalanceScores v-if="codexStore.balance" :balance="codexStore.balance" />

        <Banner v-if="showCodexBalanceSuggestion" tone="info" :icon="ArrowRightLeft">
          {{ t('settings.codex.balance.suggest', { account: codexBalanceRecommendedLabel }) }}
          <template v-if="settings.codex_auto_balance === 'false'" #actions>
            <Button
              size="xs"
              variant="outline"
              @click="handleSetDefaultCodex(codexStore.balance!.recommended_id!)"
            >
              {{ t('settings.codex.setDefault') }}
            </Button>
          </template>
        </Banner>
      </div>

      <!-- Add account -->
      <div class="border-t border-border/60 pt-3 space-y-2">
        <div class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.codex.addAccount') }}</div>
        <p class="text-meta text-muted-foreground leading-relaxed">{{ t('settings.codex.addHint') }}</p>
        <Input
          v-model="codexNewLabel"
          size="sm"
          :placeholder="t('settings.codex.labelPlaceholder')"
          @keyup.enter="handleAddCodexAccount"
        />
        <div class="flex justify-end">
          <Button
            :disabled="!codexNewLabel.trim() || codexAdding"
            @click="handleAddCodexAccount"
          >
            <Plus class="h-3.5 w-3.5" :stroke-width="2" />
            {{ codexAdding ? t('settings.aws.adding') : t('common.add') }}
          </Button>
        </div>
        <p v-if="codexAddError" class="text-meta text-destructive">{{ codexAddError }}</p>
      </div>
  </Card>
</template>
