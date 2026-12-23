<script setup lang="ts">
// Settings → "Cloudflare Accounts": each account is an isolated `wrangler login`
// (OAuth) managed by Devdy, run with Devdy's managed wrangler. Mirrors the Azure
// section: sign in (with a scope preset whose permissions are shown before the
// browser opens), sign out, validate + pick the Cloudflare account runs default
// to, edit (label, tags) and delete. The linked account is only a default for
// runs plus a warning when a command targets another one — not a boundary.
import { computed, onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  CloudLightning, Download, Loader2, LogIn, LogOut, Pencil, Plus, ShieldAlert, Trash2,
} from 'lucide-vue-next'
import { AppSelect, Badge, Banner, Button, Card, Input, SegmentedControl } from '@/components/ui'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'
import {
  useCloudflareAccountsStore, isCloudflareLoginRequired, isCloudflareWranglerMissing,
  CLOUDFLARE_SCOPE_PRESETS,
  type CloudflareAccount, type CloudflareScopePreset, type CloudflareValidation,
} from '@/stores/cloudflareAccounts'
import { scopePresetOf } from '@/lib/cloudflareAccounts'

const { t } = useI18n()
const { confirm } = useConfirm()
const { toast } = useToast()
const store = useCloudflareAccountsStore()

// --- Managed wrangler ---
const installing = ref(false)
const wranglerError = ref('')
const wranglerReady = computed(() => !!store.wrangler?.installed && !!store.wrangler?.supported)

async function handleInstallWrangler() {
  if (installing.value) return
  installing.value = true
  wranglerError.value = ''
  try {
    await store.installWrangler()
    toast.success(t('settings.cloudflare.wranglerInstalled'))
  } catch (e) {
    wranglerError.value = String(e)
  } finally {
    installing.value = false
  }
}

// --- Scope presets (shown before every sign-in) ---
const presetOptions = computed(() => CLOUDFLARE_SCOPE_PRESETS.map((p) => ({
  value: p.id,
  label: t(`settings.cloudflare.preset.${p.id}`),
})))

function presetScopes(id: CloudflareScopePreset): string[] {
  return CLOUDFLARE_SCOPE_PRESETS.find((p) => p.id === id)?.scopes ?? []
}

function grantedPresetLabel(acc: CloudflareAccount): string | null {
  const p = scopePresetOf(acc.scopes)
  return p ? t(`settings.cloudflare.preset.${p}`) : null
}

// --- Account list ---
const validations = ref<Record<string, CloudflareValidation>>({})
const accountError = ref<Record<string, string>>({})
// Busy is per account: a browser sign-in on one account must not block another.
const busy = ref<Record<string, boolean>>({})
const loggingIn = ref<Record<string, boolean>>({})
const loginNeeded = ref<Record<string, boolean>>({})
// Account whose sign-in panel (scope preset picker) is open.
const loginPanel = ref<string | null>(null)
const loginPreset = ref<Record<string, CloudflareScopePreset>>({})

function needsLogin(acc: CloudflareAccount): boolean {
  return !acc.loggedIn || !!loginNeeded.value[acc.id]
}

function fmtTime(iso: string | null | undefined): string {
  if (!iso) return ''
  const d = new Date(iso)
  return isNaN(d.getTime()) ? '' : d.toLocaleString()
}

function describeError(e: unknown): string {
  if (isCloudflareWranglerMissing(e)) return t('settings.cloudflare.wranglerMissing')
  return String(e)
}

async function runValidate(id: string) {
  accountError.value[id] = ''
  loginNeeded.value[id] = false
  delete validations.value[id]
  try {
    validations.value[id] = await store.validate(id)
  } catch (e) {
    if (isCloudflareLoginRequired(e)) loginNeeded.value[id] = true
    else accountError.value[id] = describeError(e)
  }
}

async function handleValidate(id: string) {
  if (busy.value[id]) return
  busy.value[id] = true
  try {
    await runValidate(id)
  } finally {
    busy.value[id] = false
  }
}

function openLoginPanel(acc: CloudflareAccount) {
  loginPreset.value[acc.id] = scopePresetOf(acc.scopes) ?? loginPreset.value[acc.id] ?? 'read'
  loginPanel.value = acc.id
}

async function handleLogin(id: string) {
  if (busy.value[id]) return
  const preset = loginPreset.value[id] ?? 'read'
  busy.value[id] = true
  loggingIn.value[id] = true
  accountError.value[id] = ''
  try {
    await store.login(id, preset)
    loginPanel.value = null
    loginNeeded.value[id] = false
    loggingIn.value[id] = false
    // Re-validate straight away so the Cloudflare account picker is filled.
    await runValidate(id)
  } catch (e) {
    accountError.value[id] = describeError(e)
  } finally {
    loggingIn.value[id] = false
    busy.value[id] = false
  }
}

async function handleLogout(acc: CloudflareAccount) {
  if (busy.value[acc.id]) return
  if (!(await confirm({
    title: t('settings.cloudflare.logoutTitle'),
    message: t('settings.cloudflare.logoutMessage', { label: acc.label }),
    confirmLabel: t('settings.cloudflare.logout'),
  }))) return
  busy.value[acc.id] = true
  accountError.value[acc.id] = ''
  try {
    await store.logout(acc.id)
    delete validations.value[acc.id]
  } catch (e) {
    accountError.value[acc.id] = describeError(e)
  } finally {
    busy.value[acc.id] = false
  }
}

async function handleDelete(id: string) {
  if (busy.value[id]) return
  if (!(await confirm({
    title: t('settings.cloudflare.deleteTitle'),
    message: t('settings.cloudflare.deleteMessage'),
    confirmLabel: t('common.delete'),
  }))) return
  busy.value[id] = true
  try {
    await store.remove(id)
    toast.success(t('settings.github.accountDeleted'))
  } catch (e) {
    toast.error(String(e))
  } finally {
    delete busy.value[id]
  }
}

// --- Default Cloudflare account (picked from the last validation) ---
function cfAccountOptions(id: string) {
  return (validations.value[id]?.cfAccounts ?? []).map((a) => ({
    value: a.id,
    label: a.name,
    description: a.id,
  }))
}

async function handlePickCfAccount(id: string, cfAccountId: string) {
  if (busy.value[id]) return
  busy.value[id] = true
  accountError.value[id] = ''
  try {
    await store.update(id, { cfAccountId: cfAccountId || null })
    toast.success(t('settings.github.accountUpdated'))
  } catch (e) {
    if (isCloudflareLoginRequired(e)) loginNeeded.value[id] = true
    accountError.value[id] = describeError(e)
  } finally {
    busy.value[id] = false
  }
}

// --- Edit (label, tags) ---
const editing = ref<string | null>(null)
const editLabel = ref<Record<string, string>>({})
const editTags = ref<Record<string, string>>({})

function startEdit(acc: CloudflareAccount) {
  editing.value = acc.id
  accountError.value[acc.id] = ''
  editLabel.value[acc.id] = acc.label
  editTags.value[acc.id] = acc.tags ?? ''
}

async function handleSaveEdit(id: string) {
  if (busy.value[id]) return
  busy.value[id] = true
  accountError.value[id] = ''
  try {
    await store.update(id, {
      label: editLabel.value[id]?.trim() || '',
      tags: editTags.value[id]?.trim(),
    })
    editing.value = null
    toast.success(t('settings.github.accountUpdated'))
  } catch (e) {
    accountError.value[id] = describeError(e)
  } finally {
    busy.value[id] = false
  }
}

// --- Add account: create the row, then browser `wrangler login` with the preset ---
const newLabel = ref('')
const newTags = ref('')
const newPreset = ref<CloudflareScopePreset>('read')
const adding = ref(false)
const addError = ref<string | null>(null)

async function handleAdd() {
  const label = newLabel.value.trim()
  if (!label || adding.value) return
  adding.value = true
  addError.value = null
  let created: CloudflareAccount | null = null
  try {
    created = await store.create(label, newTags.value.trim() || undefined)
    await store.login(created.id, newPreset.value)
    newLabel.value = ''
    newTags.value = ''
    toast.success(t('settings.cloudflare.accountAdded'))
    await runValidate(created.id)
  } catch (e) {
    addError.value = created
      ? t('settings.cloudflare.addLoginFailed', { error: describeError(e) })
      : describeError(e)
  } finally {
    adding.value = false
  }
}

onMounted(() => {
  store.fetch()
  store.fetchWranglerStatus()
})
</script>

<template>
  <Card body-class="p-4 space-y-4">
    <template #header>
      <CloudLightning class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('settings.cloudflare.title') }}</span>
    </template>
    <p class="text-meta text-muted-foreground leading-relaxed">
      {{ t('settings.cloudflare.intro') }}
    </p>

    <Banner :icon="ShieldAlert" class="leading-relaxed">
      <span class="text-muted-foreground">
        {{ t('settings.cloudflare.isolationWarning') }}
      </span>
    </Banner>

    <!-- Managed wrangler -->
    <div class="border border-border rounded-md p-3 space-y-2">
      <div class="flex items-center justify-between gap-2">
        <div class="min-w-0">
          <div class="text-sm font-medium">{{ t('settings.cloudflare.wranglerTitle') }}</div>
          <div class="text-meta text-muted-foreground truncate">
            <template v-if="store.wrangler">
              <span v-if="store.wrangler.installed" class="font-mono">wrangler {{ store.wrangler.version ?? '?' }}</span>
              <span v-else>{{ t('settings.cloudflare.wranglerNotInstalled') }}</span>
              <span v-if="store.wrangler.pinnedVersion"> · {{ t('settings.cloudflare.wranglerPinned', { version: store.wrangler.pinnedVersion }) }}</span>
            </template>
            <span v-else>{{ t('settings.cloudflare.wranglerUnknown') }}</span>
          </div>
        </div>
        <div class="flex items-center gap-1 shrink-0">
          <Badge v-if="wranglerReady" tone="success" size="xs">{{ t('settings.cloudflare.wranglerReady') }}</Badge>
          <Button
            v-else
            variant="outline"
            size="xs"
            :disabled="installing"
            @click="handleInstallWrangler"
          >
            <Loader2 v-if="installing" class="h-3 w-3 animate-spin" :stroke-width="1.75" />
            <Download v-else class="h-3 w-3" :stroke-width="1.75" />
            {{ store.wrangler?.installed ? t('settings.cloudflare.wranglerUpdate') : t('settings.cloudflare.wranglerInstall') }}
          </Button>
        </div>
      </div>
      <p v-if="store.wrangler && !wranglerReady" class="text-meta text-muted-foreground leading-relaxed">
        {{ store.wrangler.installed ? t('settings.cloudflare.wranglerUnsupportedHint') : t('settings.cloudflare.wranglerInstallHint') }}
      </p>
      <p v-if="wranglerError" class="text-meta text-destructive">{{ wranglerError }}</p>
    </div>

    <p v-if="store.error" class="text-meta text-destructive">{{ store.error }}</p>

    <!-- Account list -->
    <div v-if="store.accounts.length" class="space-y-2">
      <div
        v-for="acc in store.accounts"
        :key="acc.id"
        class="border border-border rounded-md p-3 space-y-2"
      >
        <template v-if="editing !== acc.id">
          <div class="flex items-center justify-between gap-2">
            <div class="min-w-0">
              <div class="flex items-center gap-1.5 min-w-0">
                <span class="text-sm font-medium truncate">{{ acc.label }}</span>
                <Badge v-if="acc.loggedIn && grantedPresetLabel(acc)" size="xs">{{ grantedPresetLabel(acc) }}</Badge>
              </div>
              <div class="text-meta text-muted-foreground truncate">
                <span v-if="acc.cfAccountName">{{ acc.cfAccountName }}</span>
                <span v-else-if="acc.cfAccountId" class="font-mono">{{ acc.cfAccountId }}</span>
                <span v-else>{{ t('settings.cloudflare.noCfAccount') }}</span>
                <span v-if="acc.cfAccountName && acc.cfAccountId"> · <span class="font-mono">{{ acc.cfAccountId }}</span></span>
              </div>
              <div class="text-meta text-muted-foreground truncate">
                <span v-if="acc.userEmail">{{ acc.userEmail }} · </span>
                <span>{{ acc.lastValidatedAt
                  ? t('settings.cloudflare.lastValidated', { time: fmtTime(acc.lastValidatedAt) })
                  : t('settings.cloudflare.neverValidated') }}</span>
              </div>
            </div>
            <div class="flex items-center gap-1 shrink-0">
              <Button
                variant="outline"
                size="xs"
                :disabled="busy[acc.id] || !acc.loggedIn"
                @click="handleValidate(acc.id)"
              >
                {{ busy[acc.id] && !loggingIn[acc.id] ? '…' : t('settings.cloudflare.validate') }}
              </Button>
              <Button
                v-if="loggingIn[acc.id] || needsLogin(acc)"
                variant="outline"
                size="xs"
                :disabled="busy[acc.id]"
                @click="openLoginPanel(acc)"
              >
                <Loader2 v-if="loggingIn[acc.id]" class="h-3 w-3 animate-spin" :stroke-width="1.75" />
                <LogIn v-else class="h-3 w-3" :stroke-width="1.75" />
                {{ t('settings.cloudflare.login') }}
              </Button>
              <Button
                v-else
                variant="ghost"
                size="icon-sm"
                :title="t('settings.cloudflare.logout')"
                :aria-label="t('settings.cloudflare.logout')"
                :disabled="busy[acc.id]"
                @click="handleLogout(acc)"
              >
                <LogOut class="h-3.5 w-3.5" :stroke-width="1.75" />
              </Button>
              <Button
                variant="ghost"
                size="icon-sm"
                :title="t('common.edit')"
                :aria-label="t('common.edit')"
                :disabled="busy[acc.id]"
                @click="startEdit(acc)"
              >
                <Pencil class="h-3.5 w-3.5" :stroke-width="1.75" />
              </Button>
              <Button
                variant="destructive-ghost"
                size="icon-sm"
                :title="t('common.delete')"
                :aria-label="t('common.delete')"
                :disabled="busy[acc.id]"
                @click="handleDelete(acc.id)"
              >
                <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
              </Button>
            </div>
          </div>

          <!-- Sign-in: pick the scope preset (permissions shown before the browser opens) -->
          <div v-if="loginPanel === acc.id" class="rounded-md bg-muted/40 p-2.5 space-y-2">
            <div class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.cloudflare.scopeLabel') }}</div>
            <SegmentedControl
              :model-value="loginPreset[acc.id] ?? 'read'"
              :options="presetOptions"
              @update:model-value="(v) => (loginPreset[acc.id] = v)"
            />
            <p class="text-meta text-muted-foreground leading-relaxed">
              {{ t(`settings.cloudflare.presetHint.${loginPreset[acc.id] ?? 'read'}`) }}
            </p>
            <p v-if="presetScopes(loginPreset[acc.id] ?? 'read').length" class="text-meta font-mono text-muted-foreground break-words">
              {{ presetScopes(loginPreset[acc.id] ?? 'read').join(' ') }}
            </p>
            <div class="flex items-center justify-end gap-2">
              <Button variant="ghost" size="xs" :disabled="busy[acc.id]" @click="loginPanel = null">{{ t('common.cancel') }}</Button>
              <Button size="xs" :disabled="busy[acc.id] || !wranglerReady" @click="handleLogin(acc.id)">
                <Loader2 v-if="loggingIn[acc.id]" class="h-3 w-3 animate-spin" :stroke-width="1.75" />
                <LogIn v-else class="h-3 w-3" :stroke-width="1.75" />
                {{ t('settings.cloudflare.loginBrowser') }}
              </Button>
            </div>
          </div>

          <Banner v-if="validations[acc.id]" tone="success">
            <div class="font-medium text-success">{{ t('settings.cloudflare.valid') }}</div>
            <p v-if="validations[acc.id].account.userEmail" class="text-muted-foreground mt-1 truncate">
              {{ validations[acc.id].account.userEmail }}
            </p>
            <div class="mt-2 space-y-1">
              <div class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.cloudflare.cfAccountLabel') }}</div>
              <p v-if="!validations[acc.id].cfAccounts.length" class="text-meta text-muted-foreground">
                {{ t('settings.cloudflare.noCfAccounts') }}
              </p>
              <AppSelect
                v-else
                size="sm"
                :model-value="acc.cfAccountId ?? ''"
                :options="cfAccountOptions(acc.id)"
                :placeholder="t('settings.cloudflare.cfAccountSelectPlaceholder')"
                :label="t('settings.cloudflare.cfAccountLabel')"
                :disabled="busy[acc.id]"
                @update:model-value="(v: string) => handlePickCfAccount(acc.id, v)"
              />
              <p class="text-meta text-muted-foreground leading-relaxed">{{ t('settings.cloudflare.cfAccountHint') }}</p>
            </div>
          </Banner>
          <Banner
            v-if="loggingIn[acc.id] || needsLogin(acc)"
            tone="warning"
            :loading="loggingIn[acc.id]"
          >
            {{ loggingIn[acc.id] ? t('settings.cloudflare.loggingIn') : t('settings.cloudflare.loginExpired') }}
          </Banner>
        </template>

        <template v-else>
          <Input v-model="editLabel[acc.id]" size="sm" :placeholder="t('settings.cloudflare.labelPlaceholder')" />
          <Input v-model="editTags[acc.id]" size="sm" :placeholder="t('settings.cloudflare.tagsPlaceholder')" />
          <p class="text-meta text-muted-foreground leading-relaxed">{{ t('settings.cloudflare.editCfAccountHint') }}</p>
          <div class="flex items-center gap-2">
            <Button
              :disabled="!editLabel[acc.id]?.trim() || busy[acc.id]"
              @click="handleSaveEdit(acc.id)"
            >
              {{ busy[acc.id] ? t('settings.cloudflare.saving') : t('common.save') }}
            </Button>
            <Button variant="outline" @click="editing = null">{{ t('common.cancel') }}</Button>
          </div>
        </template>

        <p v-if="accountError[acc.id]" class="text-meta text-destructive">{{ accountError[acc.id] }}</p>
      </div>
    </div>

    <!-- Add account: browser wrangler login into an isolated config dir -->
    <div class="border-t border-border/60 pt-3 space-y-2">
      <div class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.cloudflare.addAccount') }}</div>
      <p class="text-meta text-muted-foreground leading-relaxed">{{ t('settings.cloudflare.addHint') }}</p>
      <Banner tone="info" class="leading-relaxed">
        <span class="text-muted-foreground">{{ t('settings.cloudflare.narrowUserHint') }}</span>
      </Banner>
      <Input
        v-model="newLabel"
        size="sm"
        :disabled="adding"
        :placeholder="t('settings.cloudflare.addLabelPlaceholder')"
        @keyup.enter="handleAdd"
      />
      <Input v-model="newTags" size="sm" :disabled="adding" :placeholder="t('settings.cloudflare.tagsPlaceholder')" />
      <div class="space-y-1.5">
        <div class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.cloudflare.scopeLabel') }}</div>
        <SegmentedControl v-model="newPreset" :options="presetOptions" />
        <p class="text-meta text-muted-foreground leading-relaxed">{{ t(`settings.cloudflare.presetHint.${newPreset}`) }}</p>
        <p v-if="presetScopes(newPreset).length" class="text-meta font-mono text-muted-foreground break-words">
          {{ presetScopes(newPreset).join(' ') }}
        </p>
      </div>
      <Banner v-if="adding" tone="warning" loading>
        {{ t('settings.cloudflare.addWaiting') }}
      </Banner>
      <div class="flex justify-end">
        <Button :disabled="!newLabel.trim() || adding || !wranglerReady" @click="handleAdd">
          <Loader2 v-if="adding" class="h-3.5 w-3.5 animate-spin" :stroke-width="1.75" />
          <Plus v-else class="h-3.5 w-3.5" :stroke-width="2" />
          {{ adding ? t('settings.cloudflare.loggingIn') : t('common.add') }}
        </Button>
      </div>
      <p v-if="!wranglerReady" class="text-meta text-muted-foreground">{{ t('settings.cloudflare.addNeedsWrangler') }}</p>
      <p v-if="addError" class="text-meta text-destructive">{{ addError }}</p>
    </div>
  </Card>
</template>
