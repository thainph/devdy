<script setup lang="ts">
// First-launch engine setup overlay (màn 1 + 1b).
// Step 1: install claude + node (required) and optionally codex.
// Step 2: create a default Claude account and start the browser login flow.
// "Do this later" hides the overlay for the session; it can be re-opened
// from Settings › Engines.
import { ref, computed, onMounted, watch, onUnmounted } from 'vue'
import { useI18n } from 'vue-i18n'
import { Check, Loader2, Info, Globe, UserCircle } from 'lucide-vue-next'
import { Button, Badge } from '@/components/ui'
import { useEnginesStore, type EngineId } from '@/stores/engines'
import { useClaudeAccountsStore } from '@/stores/claudeAccounts'
import { useCodexAccountsStore, type CodexAccount } from '@/stores/codexAccounts'
import { engineDownloadSize, progressPercent } from '@/lib/engines'
import { type UnlistenFn } from '@tauri-apps/api/event'

const { t } = useI18n()
const enginesStore = useEnginesStore()
const claudeStore = useClaudeAccountsStore()
const codexStore = useCodexAccountsStore()

// Whether the user has opted to also install codex.
const installCodex = ref(false)

// Error per-engine for install attempts
const installErrors = ref<Record<EngineId, string | null>>({ claude: null, codex: null, node: null })

// Step 2 — Claude state
const accountName = ref(t('engines.setup.login.accountDefault'))
const loginWaiting = ref(false)
const loginError = ref<string | null>(null)
const loginDone = ref(false)

// Step 2 — Codex state (optional)
const codexAccountName = ref(t('engines.setup.login.codexAccountDefault'))
const codexLoginWaiting = ref(false)
const codexLoginError = ref<string | null>(null)
const codexLoginDone = ref(false)
const codexSetupAccount = ref<CodexAccount | null>(null)
let unlistenCodexDevice: UnlistenFn | null = null

const claudeStatus = computed(() => enginesStore.claudeStatus)
const nodeStatus = computed(() => enginesStore.nodeStatus)
const codexStatus = computed(() => enginesStore.codexStatus)

/** Returns true when all selected engines are installed. */
const allSelectedInstalled = computed(() => {
  const claudeOk = claudeStatus.value?.state === 'ok'
  const nodeOk = nodeStatus.value?.state === 'ok'
  const codexOk = !installCodex.value || codexStatus.value?.state === 'ok'
  return claudeOk && nodeOk && codexOk
})

/** Returns true when any selected engine is actively installing. */
const anyInstalling = computed(() => {
  const claudeInstalling = claudeStatus.value?.state === 'installing'
  const nodeInstalling = nodeStatus.value?.state === 'installing'
  const codexInstalling = installCodex.value && codexStatus.value?.state === 'installing'
  return claudeInstalling || nodeInstalling || codexInstalling
})

function engineProgress(id: EngineId) {
  const st = enginesStore.statusForEngine(id)
  if (!st?.progress) return null
  const pct = progressPercent(st.progress.downloadedBytes, st.progress.totalBytes)
  return { phase: st.progress.phase, pct, bytes: st.progress.downloadedBytes, total: st.progress.totalBytes }
}

// On mount, auto-start installation for any missing required engine so the
// Continue button (enabled only when all ok) becomes active without the user
// having to click a separate "Install" button first.
onMounted(async () => {
  const claudeMissing = claudeStatus.value?.state === 'missing' && !claudeStatus.value?.installedVersion
  const nodeMissing = nodeStatus.value?.state === 'missing' && !nodeStatus.value?.installedVersion
  if ((claudeMissing || nodeMissing) && !anyInstalling.value) {
    await startInstall()
  }
})

// When Codex is ticked, auto-install it if it isn't already ok.
watch(installCodex, async (checked) => {
  if (checked && codexStatus.value?.state === 'missing' && !anyInstalling.value) {
    installErrors.value['codex'] = null
    try {
      await enginesStore.install('codex')
    } catch (e) {
      const err = e as { code?: string; message?: string }
      installErrors.value['codex'] = err?.code ?? 'install_failed'
    }
    await enginesStore.fetchStatus()
  }
})

async function startInstall() {
  // Start installing required engines plus optional ones.
  const toInstall: EngineId[] = ['claude', 'node']
  if (installCodex.value) toInstall.push('codex')

  for (const eng of toInstall) {
    const st = enginesStore.statusForEngine(eng)
    if (st?.state !== 'ok') {
      installErrors.value[eng] = null
      try {
        await enginesStore.install(eng)
      } catch (e) {
        const err = e as { code?: string; message?: string }
        installErrors.value[eng] = err?.code ?? 'install_failed'
      }
    }
  }
  await enginesStore.fetchStatus()
}

async function retryEngine(id: EngineId) {
  installErrors.value[id] = null
  try {
    await enginesStore.install(id)
  } catch (e) {
    const err = e as { code?: string; message?: string }
    installErrors.value[id] = err?.code ?? 'install_failed'
  }
  await enginesStore.fetchStatus()
}

async function handleContinue() {
  if (enginesStore.setupStep === 1) {
    // Button is disabled unless allSelectedInstalled, so this always advances.
    enginesStore.advanceToLoginStep()
    return
  }
  // In step 2, the Continue button only appears when !installCodex (old flow).
  // When installCodex, the user clicks individual login buttons + "Done".
  await handleLogin()
}

async function handleLogin() {
  loginError.value = null
  loginWaiting.value = true
  try {
    const label = accountName.value.trim() || t('engines.setup.login.accountDefault')
    const account = await claudeStore.create(label)
    await claudeStore.login(account.id)
    loginDone.value = true
    if (!installCodex.value) {
      // No codex: auto-dismiss as before.
      enginesStore.dismissSetup()
    }
  } catch (e) {
    const msg = String(e)
    if (!msg.includes('cancelled')) loginError.value = msg
  } finally {
    loginWaiting.value = false
  }
}

async function handleCodexSetupLogin() {
  if (codexLoginWaiting.value) return
  codexLoginError.value = null
  codexLoginWaiting.value = true
  try {
    const label = codexAccountName.value.trim() || t('engines.setup.login.codexAccountDefault')
    if (!codexSetupAccount.value) {
      codexSetupAccount.value = await codexStore.create(label)
    }
    await codexStore.login(codexSetupAccount.value.id, 'browser')
    codexLoginDone.value = true
  } catch (e) {
    const msg = String(e)
    if (!msg.includes('cancelled') && !msg.includes('codex_login_cancelled')) codexLoginError.value = msg
  } finally {
    codexLoginWaiting.value = false
  }
}

function handleSkip() {
  enginesStore.dismissSetup()
}

function handleFinish() {
  enginesStore.dismissSetup()
}

onUnmounted(() => {
  if (unlistenCodexDevice) { unlistenCodexDevice(); unlistenCodexDevice = null }
})

function formatProgress(id: EngineId): string {
  const p = engineProgress(id)
  if (!p) return ''
  if (p.total) {
    const mb = (b: number) => (b / (1024 * 1024)).toFixed(0)
    return `${mb(p.bytes)} / ${mb(p.total)} MB`
  }
  return `${(p.bytes / (1024 * 1024)).toFixed(0)} MB`
}
</script>

<template>
  <div class="fixed inset-0 z-50 flex items-center justify-center bg-background p-4">
    <div class="w-full max-w-[560px] rounded-xl border border-border bg-card p-[22px] shadow-xl">
      <!-- Step indicators -->
      <div class="mb-4 flex flex-wrap items-center gap-2">
        <span
          class="flex items-center gap-1.5 text-xs"
          :class="enginesStore.setupStep === 1 ? 'text-foreground' : 'text-muted-foreground'"
        >
          <span
            class="flex h-[18px] w-[18px] items-center justify-center rounded-full text-[11px] font-semibold"
            :class="enginesStore.setupStep === 1 ? 'bg-primary text-primary-foreground' : 'bg-muted text-muted-foreground'"
          >1</span>
          {{ t('engines.setup.step1') }}
        </span>
        <span class="h-px w-4 bg-border" aria-hidden="true" />
        <span
          class="flex items-center gap-1.5 text-xs"
          :class="enginesStore.setupStep === 2 ? 'text-foreground' : 'text-muted-foreground'"
        >
          <span
            class="flex h-[18px] w-[18px] items-center justify-center rounded-full text-[11px] font-semibold"
            :class="enginesStore.setupStep === 2 ? 'bg-primary text-primary-foreground' : 'bg-muted text-muted-foreground'"
          >2</span>
          {{ t('engines.setup.step2') }}
        </span>
      </div>

      <!-- Step 1: Install engines -->
      <template v-if="enginesStore.setupStep === 1">
        <h2 class="text-base font-semibold">{{ t('engines.setup.title') }}</h2>
        <p class="mt-1.5 mb-4 text-sm text-muted-foreground">{{ t('engines.setup.intro') }}</p>

        <div class="rounded-lg border border-border overflow-hidden">
          <!-- Claude -->
          <div class="grid grid-cols-[auto_1fr_auto] items-center gap-x-3 gap-y-2 px-3.5 py-3 bg-card">
            <!-- locked checkbox (required) -->
            <span class="flex h-4 w-4 items-center justify-center rounded bg-primary opacity-60" title="Required">
              <Check class="h-2.5 w-2.5 text-primary-foreground" :stroke-width="3" />
            </span>
            <div>
              <div class="flex flex-wrap items-center gap-2">
                <span class="font-semibold">{{ t('engines.setup.engines.claude.name') }}</span>
                <span class="font-mono text-xs text-subtle-foreground">{{ claudeStatus?.requiredVersion }}</span>
                <span
                  class="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 text-2xs font-semibold"
                  :class="claudeStatus?.state === 'ok'
                    ? 'bg-success text-success-foreground border-success'
                    : claudeStatus?.state === 'installing'
                      ? 'bg-info text-info-foreground border-info'
                      : 'bg-muted-foreground text-background border-muted-foreground'"
                >
                  {{ t(`engines.state.${claudeStatus?.state ?? 'checking'}`) }}
                </span>
              </div>
              <p class="mt-0.5 text-xs text-muted-foreground">
                {{ t('engines.setup.engines.claude.desc', { size: engineDownloadSize('claude') }) }}
              </p>
              <!-- progress bar -->
              <template v-if="claudeStatus?.state === 'installing' && claudeStatus.progress">
                <div class="mt-1.5 grid gap-1">
                  <div class="h-1.5 overflow-hidden rounded-full bg-muted">
                    <div
                      class="h-full rounded-full bg-info transition-all"
                      :style="{ width: `${progressPercent(claudeStatus.progress.downloadedBytes, claudeStatus.progress.totalBytes) ?? 0}%` }"
                    />
                  </div>
                  <p class="text-xs text-muted-foreground">{{ formatProgress('claude') }}</p>
                </div>
              </template>
              <div v-if="installErrors['claude']" class="mt-0.5 flex flex-wrap items-center gap-2">
                <p class="text-xs text-destructive">
                  {{ t('engines.banner.error.title', { engine: t('engines.setup.engines.claude.name') }) }}
                  <span class="font-mono">({{ installErrors['claude'] }})</span>
                </p>
                <Button size="xs" variant="outline" @click="retryEngine('claude')">
                  {{ t('engines.banner.error.retryBtn') }}
                </Button>
              </div>
            </div>
            <!-- cancel button for installing state -->
            <Button
              v-if="claudeStatus?.state === 'installing'"
              size="xs"
              variant="ghost"
              @click="enginesStore.cancelInstall('claude')"
            >
              {{ t('engines.settings.actions.cancel') }}
            </Button>
            <span v-else />
          </div>

          <!-- Node -->
          <div class="grid grid-cols-[auto_1fr_auto] items-center gap-x-3 gap-y-2 px-3.5 py-3 bg-card border-t border-border">
            <span class="flex h-4 w-4 items-center justify-center rounded bg-primary opacity-60" title="Required">
              <Check class="h-2.5 w-2.5 text-primary-foreground" :stroke-width="3" />
            </span>
            <div>
              <div class="flex flex-wrap items-center gap-2">
                <span class="font-semibold">{{ t('engines.setup.engines.node.name') }}</span>
                <span class="font-mono text-xs text-subtle-foreground">{{ nodeStatus?.requiredVersion }}</span>
                <span
                  class="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 text-2xs font-semibold"
                  :class="nodeStatus?.state === 'ok'
                    ? 'bg-success text-success-foreground border-success'
                    : nodeStatus?.state === 'installing'
                      ? 'bg-info text-info-foreground border-info'
                      : 'bg-muted-foreground text-background border-muted-foreground'"
                >
                  {{ t(`engines.state.${nodeStatus?.state ?? 'checking'}`) }}
                </span>
              </div>
              <p class="mt-0.5 text-xs text-muted-foreground">{{ t('engines.setup.engines.node.desc') }}</p>
              <template v-if="nodeStatus?.state === 'installing' && nodeStatus.progress">
                <div class="mt-1.5 grid gap-1">
                  <div class="h-1.5 overflow-hidden rounded-full bg-muted">
                    <div
                      class="h-full rounded-full bg-info transition-all"
                      :style="{ width: `${progressPercent(nodeStatus.progress.downloadedBytes, nodeStatus.progress.totalBytes) ?? 0}%` }"
                    />
                  </div>
                  <p class="text-xs text-muted-foreground">{{ formatProgress('node') }}</p>
                </div>
              </template>
              <div v-if="installErrors['node']" class="mt-0.5 flex flex-wrap items-center gap-2">
                <p class="text-xs text-destructive">
                  {{ t('engines.banner.error.title', { engine: t('engines.setup.engines.node.name') }) }}
                  <span class="font-mono">({{ installErrors['node'] }})</span>
                </p>
                <Button size="xs" variant="outline" @click="retryEngine('node')">
                  {{ t('engines.banner.error.retryBtn') }}
                </Button>
              </div>
            </div>
            <Button
              v-if="nodeStatus?.state === 'installing'"
              size="xs"
              variant="ghost"
              @click="enginesStore.cancelInstall('node')"
            >
              {{ t('engines.settings.actions.cancel') }}
            </Button>
            <span v-else />
          </div>

          <!-- Codex (optional) -->
          <div class="grid grid-cols-[auto_1fr_auto] items-center gap-x-3 gap-y-2 px-3.5 py-3 bg-card border-t border-border">
            <button
              type="button"
              class="flex h-4 w-4 cursor-pointer items-center justify-center rounded border-[1.5px] border-input bg-card transition"
              :class="installCodex ? 'bg-primary border-primary' : 'border-input'"
              :aria-checked="installCodex"
              role="checkbox"
              @click="installCodex = !installCodex"
            >
              <Check v-if="installCodex" class="h-2.5 w-2.5 text-primary-foreground" :stroke-width="3" />
            </button>
            <div>
              <div class="flex flex-wrap items-center gap-2">
                <span class="font-semibold">{{ t('engines.setup.engines.codex.name') }}</span>
                <span class="font-mono text-xs text-subtle-foreground">{{ codexStatus?.requiredVersion }}</span>
                <span
                  class="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 text-2xs font-semibold"
                  :class="codexStatus?.state === 'ok'
                    ? 'bg-success text-success-foreground border-success'
                    : codexStatus?.state === 'installing'
                      ? 'bg-info text-info-foreground border-info'
                      : 'bg-muted-foreground text-background border-muted-foreground'"
                >
                  {{ t(`engines.state.${codexStatus?.state ?? 'checking'}`) }}
                </span>
              </div>
              <p class="mt-0.5 text-xs text-muted-foreground">
                {{ t('engines.setup.engines.codex.desc', { size: engineDownloadSize('codex') }) }}
              </p>
              <template v-if="codexStatus?.state === 'installing' && codexStatus.progress">
                <div class="mt-1.5 grid gap-1">
                  <div class="h-1.5 overflow-hidden rounded-full bg-muted">
                    <div
                      class="h-full rounded-full bg-info transition-all"
                      :style="{ width: `${progressPercent(codexStatus.progress.downloadedBytes, codexStatus.progress.totalBytes) ?? 0}%` }"
                    />
                  </div>
                  <p class="text-xs text-muted-foreground">{{ formatProgress('codex') }}</p>
                </div>
              </template>
              <div v-if="installErrors['codex']" class="mt-0.5 flex flex-wrap items-center gap-2">
                <p class="text-xs text-destructive">
                  {{ t('engines.banner.error.title', { engine: t('engines.setup.engines.codex.name') }) }}
                  <span class="font-mono">({{ installErrors['codex'] }})</span>
                </p>
                <Button size="xs" variant="outline" @click="retryEngine('codex')">
                  {{ t('engines.banner.error.retryBtn') }}
                </Button>
              </div>
            </div>
            <Button
              v-if="codexStatus?.state === 'installing'"
              size="xs"
              variant="ghost"
              @click="enginesStore.cancelInstall('codex')"
            >
              {{ t('engines.settings.actions.cancel') }}
            </Button>
            <span v-else />
          </div>
        </div>

        <div class="mt-4 flex flex-wrap items-center justify-between gap-3">
          <Button variant="ghost" size="sm" @click="handleSkip">{{ t('engines.setup.skipBtn') }}</Button>
          <Button
            size="sm"
            :disabled="!allSelectedInstalled || anyInstalling"
            @click="handleContinue"
          >
            <Loader2 v-if="anyInstalling" class="h-3.5 w-3.5 animate-spin" />
            {{ allSelectedInstalled ? t('engines.setup.continueBtn') : t('engines.setup.step1') }}
          </Button>
        </div>
      </template>

      <!-- Step 2: Login accounts -->
      <template v-else>
        <h2 class="text-base font-semibold">{{ installCodex ? t('engines.setup.login.title') : t('engines.setup.login.titleClaude') }}</h2>
        <p class="mt-1.5 mb-4 text-sm text-muted-foreground">{{ installCodex ? t('engines.setup.login.intro') : t('engines.setup.login.introClaude') }}</p>

        <!-- Claude login block -->
        <div class="rounded-lg border border-border p-3.5 grid gap-2.5">
          <div class="flex items-center gap-1.5 text-sm font-semibold">
            <UserCircle class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
            {{ t('engines.setup.login.claudeBlock') }}
            <Badge size="sm" tone="info">{{ t('engines.setup.login.codexRequired') }}</Badge>
          </div>

          <template v-if="loginDone">
            <div class="flex items-center gap-2 rounded-md bg-success/10 px-2.5 py-2 text-xs text-success">
              <Check class="h-3.5 w-3.5" :stroke-width="2.5" />
              <span>{{ accountName }}</span>
            </div>
          </template>
          <template v-else>
            <div class="flex items-start gap-2.5 rounded-lg border border-info/30 bg-info/10 px-3 py-2.5 text-xs text-foreground">
              <Info class="mt-px h-3.5 w-3.5 shrink-0 text-info" :stroke-width="2" />
              <p>{{ t('engines.setup.login.infoHint') }}</p>
            </div>
            <div class="grid gap-1">
              <label class="text-xs text-muted-foreground" for="setup-account-name">
                {{ t('engines.setup.login.accountLabel') }}
              </label>
              <input
                id="setup-account-name"
                v-model="accountName"
                class="h-[30px] rounded-md border border-input bg-card px-2.5 text-sm text-foreground focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                type="text"
              />
            </div>
            <p v-if="loginError" class="text-xs text-destructive">{{ loginError }}</p>
            <Button size="sm" :disabled="loginWaiting" class="w-fit" @click="handleLogin">
              <Loader2 v-if="loginWaiting" class="h-3.5 w-3.5 animate-spin" />
              {{ t('engines.setup.login.loginBtn') }}
            </Button>
          </template>
        </div>

        <!-- Codex login block (only when installCodex ticked in step 1) -->
        <div v-if="installCodex" class="mt-2.5 rounded-lg border border-border p-3.5 grid gap-2.5">
          <div class="flex items-center gap-1.5 text-sm font-semibold">
            <Globe class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
            {{ t('engines.setup.login.codexBlock') }}
            <Badge size="sm" tone="neutral">{{ t('engines.setup.login.codexOptional') }}</Badge>
          </div>

          <template v-if="codexLoginDone">
            <div class="flex items-center gap-2 rounded-md bg-success/10 px-2.5 py-2 text-xs text-success">
              <Check class="h-3.5 w-3.5" :stroke-width="2.5" />
              <span>{{ codexAccountName }}</span>
            </div>
          </template>
          <template v-else>
            <div class="flex items-start gap-2.5 rounded-lg border border-info/30 bg-info/10 px-3 py-2.5 text-xs text-foreground">
              <Info class="mt-px h-3.5 w-3.5 shrink-0 text-info" :stroke-width="2" />
              <p>{{ t('engines.setup.login.codexInfoHint') }}</p>
            </div>
            <div class="grid gap-1">
              <label class="text-xs text-muted-foreground">{{ t('engines.setup.login.accountLabel') }}</label>
              <input
                v-model="codexAccountName"
                class="h-[30px] rounded-md border border-input bg-card px-2.5 text-sm text-foreground focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                type="text"
              />
            </div>
            <p v-if="codexLoginError" class="text-xs text-destructive">{{ codexLoginError }}</p>
            <div class="flex items-center gap-3 flex-wrap">
              <Button size="sm" :disabled="codexLoginWaiting" @click="handleCodexSetupLogin">
                <Loader2 v-if="codexLoginWaiting" class="h-3.5 w-3.5 animate-spin" />
                {{ t('engines.setup.login.codexLoginBtn') }}
              </Button>
            </div>
          </template>
        </div>

        <div class="mt-4 flex flex-wrap items-center justify-between gap-3">
          <Button variant="ghost" size="sm" @click="handleSkip">{{ t('engines.setup.skipBtn') }}</Button>
          <Button
            v-if="installCodex"
            size="sm"
            :disabled="!loginDone"
            @click="handleFinish"
          >
            {{ t('engines.setup.login.doneBtn') }}
          </Button>
          <Button v-else size="sm" :disabled="loginWaiting" @click="handleLogin">
            <Loader2 v-if="loginWaiting" class="h-3.5 w-3.5 animate-spin" />
            {{ t('engines.setup.login.loginBtn') }}
          </Button>
        </div>
      </template>
    </div>
  </div>
</template>
