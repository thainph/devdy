<script setup lang="ts">
// Right pane of the Servers screen: one server's form (or a new draft when
// `server` is null), edited inline and saved with Save / ⌘/Ctrl+S. The header
// title follows the Label field, like the Skills pane, and the meta line its
// tags and auth method. Above the form, a status card (last check + Test), the
// last test's outcome and the SSH command with Copy.
// The host keys this component per selection, so the form is seeded once from
// the props and later store refreshes (e.g. a test updating the status) never
// overwrite what is being typed. Tests and deletes go through the host, which
// also remembers each server's last test result while the screen lives.
import { computed, ref, useId, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { open, save } from '@tauri-apps/plugin-dialog'
import {
  AlertCircle, AlertTriangle, CheckCircle2, CopyPlus, Download, KeyRound, Loader2, MoreHorizontal, Plug, ShieldCheck, Trash2,
  Upload, X, XCircle,
} from 'lucide-vue-next'
import { Banner, Button, DropdownItem, DropdownMenu, DropdownSeparator, Input, SegmentedControl } from '@/components/ui'
import DetailHeader from '@/components/listDetail/DetailHeader.vue'
import DetailSection from '@/components/listDetail/DetailSection.vue'
import { useToast } from '@/composables/useToast'
import { relativeAge } from '@/lib/itemText'
import { splitTags } from '@/lib/listGroups'
import { addTags, joinTags, keyNeedsPassphraseWarning, keyState, serverStatus, type ServerStatus } from '@/lib/serverRows'
import {
  useServersStore,
  type AuthMethod,
  type TestConnectionResult,
  type VpsServer,
} from '@/stores/servers'

export type ServerPrefill = Pick<VpsServer, 'label' | 'host' | 'port' | 'username' | 'auth_method' | 'tags'>

type Field = 'label' | 'host' | 'port' | 'username' | 'key'

const props = withDefaults(
  defineProps<{
    /** null = a new, unsaved draft. */
    server: VpsServer | null
    /** Seeds a new draft (Duplicate). */
    prefill?: ServerPrefill | null
    testResult?: TestConnectionResult | null
    testing?: boolean
    deleting?: boolean
  }>(),
  { prefill: null, testResult: null, testing: false, deleting: false },
)

const emit = defineEmits<{
  saved: [server: VpsServer, created: boolean]
  test: []
  delete: []
  duplicate: []
}>()

const store = useServersStore()
const { toast } = useToast()
const { t, te } = useI18n()

const isNew = computed(() => !props.server)

const label = ref('')
const host = ref('')
const port = ref('22')
const username = ref('')
const authMethod = ref<AuthMethod>('agent')
const privateKeyPath = ref('')
const privateKeySourcePath = ref('')
const tags = ref<string[]>([])
const tagInput = ref('')
const passphrase = ref('')
// True for an existing server that already has a stored passphrase; leaving
// the field blank then keeps it (BR-005 / AC-008).
const hasStoredPassphrase = ref(false)

const saving = ref(false)
const validationError = ref<{ field: Field; message: string } | null>(null)

const isKey = computed(() => authMethod.value === 'key')

function snapshot(): string {
  return JSON.stringify([
    label.value, host.value, String(port.value), username.value, authMethod.value,
    privateKeyPath.value, privateKeySourcePath.value, joinTags(tags.value), passphrase.value,
  ])
}

function applyServer(s: ServerPrefill & Partial<VpsServer>) {
  label.value = s.label
  host.value = s.host
  port.value = String(s.port)
  username.value = s.username
  authMethod.value = s.auth_method
  privateKeyPath.value = s.private_key_path ?? ''
  privateKeySourcePath.value = ''
  tags.value = splitTags(s.tags)
  tagInput.value = ''
  passphrase.value = ''
  hasStoredPassphrase.value = s.has_passphrase ?? false
}

// A new draft's baseline is the blank form, so a duplicate's prefilled values
// count as changes and can be saved straight away.
const baseline = ref(snapshot())
if (props.server) {
  applyServer(props.server)
  baseline.value = snapshot()
} else if (props.prefill) {
  applyServer(props.prefill)
}

const dirty = computed(() => snapshot() !== baseline.value || tagInput.value.trim() !== '')
const canSave = computed(() => dirty.value && !saving.value)

defineExpose({ dirty })

// Outside edits (another window, the AI via the devdy MCP tools) refresh a
// pane with nothing unsaved, so the next save doesn't overwrite them.
watch(
  () => props.server,
  (s) => {
    if (!s || dirty.value || saving.value) return
    applyServer(s)
    baseline.value = snapshot()
  },
)

// ── Private key ─────────────────────────────────────────────────────────────

function basename(path: string): string {
  const clean = path.trim().replace(/[/\\]+$/, '')
  if (!clean) return ''
  const slash = Math.max(clean.lastIndexOf('/'), clean.lastIndexOf('\\'))
  return slash >= 0 ? clean.slice(slash + 1) : clean
}

// Where the saved server's key lives: the Keychain (Devdy-managed, no file) or the
// user's own key file. Only meaningful while the auth method is still "key".
const savedKey = computed(() => (props.server && props.server.auth_method === 'key' ? keyState(props.server) : 'none'))
const inKeychain = computed(() => savedKey.value === 'keychain' || savedKey.value === 'keychainMissing')
const selectedPrivateKeyName = computed(() => basename(privateKeySourcePath.value))
const storedPrivateKeyName = computed(() => {
  if (inKeychain.value) return props.server?.key_file_name ?? ''
  return basename(privateKeyPath.value)
})
const privateKeyName = computed(() => selectedPrivateKeyName.value || storedPrivateKeyName.value)
const privateKeyStateLabel = computed(() => {
  if (selectedPrivateKeyName.value) return t('servers.editor.selectedKeyFile')
  if (savedKey.value === 'keychain') return t('servers.editor.keyInKeychain')
  if (savedKey.value === 'keychainMissing') return t('servers.editor.keyMissingInKeychain')
  if (savedKey.value === 'file' || savedKey.value === 'fileMissing') return t('servers.editor.externalKeyFile')
  if (storedPrivateKeyName.value) return t('servers.editor.storedKeyFile')
  return t('servers.editor.noPrivateKey')
})
const showFingerprint = computed(() => !selectedPrivateKeyName.value && !!props.server?.key_fingerprint && savedKey.value !== 'none')
const showNoPassphraseWarning = computed(
  () => !selectedPrivateKeyName.value && !!props.server && isKey.value && keyNeedsPassphraseWarning(props.server),
)
const canImportKey = computed(() => !selectedPrivateKeyName.value && isKey.value && savedKey.value === 'file')
const canExportKey = computed(() => !!props.server && props.server.auth_method === 'key' && savedKey.value === 'keychain')
const importingKey = ref(false)

async function handleImportKey() {
  if (!props.server || importingKey.value) return
  if (dirty.value) {
    toast.error(t('servers.editor.saveBeforeImport'))
    return
  }
  importingKey.value = true
  try {
    const updated = await store.importKey(props.server.id)
    applyServer(updated)
    baseline.value = snapshot()
    toast.success(t('servers.editor.toast.keyImported'))
    emit('saved', updated, false)
  } catch (e) {
    toast.error(String(e))
  } finally {
    importingKey.value = false
  }
}

async function handleExportKey() {
  const s = props.server
  if (!s) return
  const dest = await save({
    title: t('servers.detail.exportKeyDialog'),
    defaultPath: s.key_file_name || 'id_key',
  })
  if (!dest) return
  try {
    await store.exportKey(s.id, dest)
    toast.success(t('servers.detail.toast.keyExported'))
  } catch (e) {
    const code = String(e)
    if (code === 'auth_cancelled') return
    toast.error(te(`servers.detail.exportError.${code}`) ? t(`servers.detail.exportError.${code}`) : code)
  }
}

const authOptions = computed<{ value: AuthMethod; label: string }[]>(() => [
  { value: 'agent', label: t('servers.editor.authOptionAgent') },
  { value: 'key', label: t('servers.editor.authOptionKey') },
])

async function handleChoosePrivateKey() {
  const selected = await open({
    multiple: false,
    title: t('servers.editor.selectKeyDialog'),
  })
  const path = Array.isArray(selected) ? selected[0] : selected
  if (path) privateKeySourcePath.value = path
}

// ── Tags ────────────────────────────────────────────────────────────────────

function commitTagInput() {
  tags.value = addTags(tags.value, tagInput.value)
  tagInput.value = ''
}

function onTagKeydown(e: KeyboardEvent) {
  if (e.isComposing || e.keyCode === 229) return
  if (e.key === 'Enter' || e.key === ',') {
    e.preventDefault()
    commitTagInput()
  } else if (e.key === 'Backspace' && !tagInput.value && tags.value.length > 0) {
    tags.value = tags.value.slice(0, -1)
  }
}

function removeTag(tag: string) {
  tags.value = tags.value.filter((x) => x !== tag)
}

// ── Validation + save ───────────────────────────────────────────────────────

function validate(): { field: Field; message: string } | null {
  if (!label.value.trim()) return { field: 'label', message: t('servers.editor.validation.labelRequired') }
  if (!host.value.trim()) return { field: 'host', message: t('servers.editor.validation.hostRequired') }
  if (!username.value.trim()) return { field: 'username', message: t('servers.editor.validation.usernameRequired') }
  const p = Number(port.value)
  if (!Number.isInteger(p) || p < 1 || p > 65535) {
    return { field: 'port', message: t('servers.editor.validation.portRange') }
  }
  const keychainKey = inKeychain.value && !!props.server?.key_present
  if (isKey.value && !keychainKey && !privateKeyPath.value.trim() && !privateKeySourcePath.value.trim()) {
    return { field: 'key', message: t('servers.editor.validation.keyRequired') }
  }
  return null
}

// A shown error goes away (or moves on) as soon as the form is fixed.
watch(snapshot, () => {
  if (validationError.value) validationError.value = validate()
})

function fieldError(field: Field): string | null {
  return validationError.value?.field === field ? validationError.value.message : null
}

async function handleSave() {
  if (!canSave.value) return
  if (tagInput.value.trim()) commitTagInput()
  const err = validate()
  if (err) {
    validationError.value = err
    return
  }
  validationError.value = null
  saving.value = true

  const base = {
    label: label.value.trim(),
    host: host.value.trim(),
    port: Number(port.value),
    username: username.value.trim(),
    auth_method: authMethod.value,
    private_key_path: isKey.value ? privateKeyPath.value.trim() : null,
    private_key_source_path: isKey.value && privateKeySourcePath.value.trim()
      ? privateKeySourcePath.value.trim()
      : null,
    tags: joinTags(tags.value),
    // Omitted when blank so an existing secret is kept untouched.
    passphrase: passphrase.value.length > 0 ? passphrase.value : null,
  }
  try {
    if (props.server) {
      const updated = await store.updateServer({ id: props.server.id, ...base })
      applyServer(updated)
      baseline.value = snapshot()
      toast.success(t('servers.editor.toast.saved'))
      emit('saved', updated, false)
    } else {
      const created = await store.createServer(base)
      baseline.value = snapshot()
      toast.success(t('servers.editor.toast.saved'))
      emit('saved', created, true)
    }
  } catch (e) {
    toast.error(String(e))
  } finally {
    saving.value = false
  }
}

function onKeydown(e: KeyboardEvent) {
  if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 's') {
    e.preventDefault()
    void handleSave()
  }
}

// ── Header ──────────────────────────────────────────────────────────────────

// Follows the form, like the title.
const meta = computed(() => {
  if (!props.server) return t('servers.detail.unsavedMeta')
  const tagText = tags.value.length > 0 ? tags.value.join(', ') : t('servers.detail.noTags')
  return `${tagText} · ${t(isKey.value ? 'servers.detail.authKey' : 'servers.detail.authAgent')}`
})

// ── Status card ─────────────────────────────────────────────────────────────

/** The saved server's last check (a draft has none yet). */
const status = computed<ServerStatus>(() => (props.server ? serverStatus(props.server) : 'unknown'))

const statusTitle = computed(() => {
  if (props.testing) return t('servers.editor.testing')
  return status.value === 'unknown' ? t('servers.list.status.notChecked') : t(`servers.list.status.${status.value}`)
})

const statusLine = computed(() => {
  const s = props.server
  if (!s) return t('servers.editor.saveFirstThenTest')
  if (props.testing) return t('servers.detail.testingHint')
  return s.last_checked_at
    ? t('servers.detail.checked', { age: relativeAge(s.last_checked_at) })
    : t('servers.detail.neverChecked')
})

// Full class strings so Tailwind can see them; testing reads as neutral.
const STATUS_TONE: Record<ServerStatus, { card: string; title: string; dot: string }> = {
  online: { card: 'bg-success/10', title: 'text-success', dot: 'bg-success' },
  offline: { card: 'bg-destructive/10', title: 'text-destructive', dot: 'bg-destructive' },
  unknown: { card: 'bg-muted', title: 'text-foreground', dot: 'border-2 border-subtle-foreground' },
}
const tone = computed(() => STATUS_TONE[props.testing ? 'unknown' : status.value])

const labelClass = 'text-meta font-medium text-muted-foreground'
/** Prefix for the field / error-message ids that tie labels and errors to inputs. */
const fid = useId()
</script>

<template>
  <section class="flex min-w-0 flex-1 flex-col" @keydown="onKeydown">
    <DetailHeader :title="label" :placeholder="t('servers.detail.newTitle')">
      <template #meta>{{ meta }}</template>
      <template #actions>
        <Button size="sm" :disabled="!canSave" :title="t('servers.detail.saveHint')" @click="handleSave">
          {{ saving ? t('servers.editor.saving') : t('common.save') }}
        </Button>
        <DropdownMenu v-if="server" align="right">
          <template #trigger>
            <Button variant="outline" size="icon" :title="t('servers.detail.moreActions')" :aria-label="t('servers.detail.moreActions')">
              <MoreHorizontal class="h-3.5 w-3.5" :stroke-width="1.75" />
            </Button>
          </template>
          <DropdownItem v-if="canExportKey" @click="handleExportKey">
            <Download class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('servers.detail.exportKey') }}
          </DropdownItem>
          <DropdownItem @click="emit('duplicate')">
            <CopyPlus class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('servers.detail.duplicate') }}
          </DropdownItem>
          <DropdownSeparator />
          <DropdownItem variant="destructive" :disabled="deleting" @click="emit('delete')">
            <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('common.delete') }}
          </DropdownItem>
        </DropdownMenu>
      </template>
    </DetailHeader>

    <div class="min-h-0 flex-1 overflow-y-auto px-5">
      <div class="max-w-2xl">
        <!-- Status: the saved server's last check and Test (a draft has to be
             saved first), then this session's last test outcome. -->
        <div class="mt-4 flex items-center gap-3 rounded-lg px-3.5 py-3" :class="tone.card">
          <Loader2 v-if="testing" class="h-3.5 w-3.5 shrink-0 animate-spin text-primary" :stroke-width="2.5" aria-hidden="true" />
          <span v-else class="h-3.5 w-3.5 shrink-0 rounded-full" :class="tone.dot" aria-hidden="true" />
          <div class="min-w-0 flex-1" role="status">
            <div class="text-sm font-semibold" :class="tone.title">{{ statusTitle }}</div>
            <p class="text-meta text-muted-foreground">{{ statusLine }}</p>
          </div>
          <Button
            variant="outline"
            size="xs"
            class="shrink-0"
            :disabled="isNew || testing"
            :title="isNew ? t('servers.editor.saveFirst') : t('servers.list.testTitle')"
            @click="emit('test')"
          >
            <Loader2 v-if="testing" class="h-3 w-3 animate-spin" :stroke-width="2" />
            <Plug v-else class="h-3 w-3" :stroke-width="1.75" />
            {{ testing ? t('servers.editor.testing') : t('servers.detail.test') }}
          </Button>
        </div>
        <Banner
          v-if="!isNew && testResult && !testing"
          class="mt-2"
          :tone="testResult.ok ? 'success' : 'destructive'"
          :icon="testResult.ok ? CheckCircle2 : XCircle"
        >
          {{ testResult.code && te(`servers.testError.${testResult.code}`) ? t(`servers.testError.${testResult.code}`) : testResult.message }}
        </Banner>

        <!-- Connection -->
        <DetailSection :title="t('servers.editor.connection')">
          <div class="space-y-1.5">
            <label :for="`${fid}-label`" :class="labelClass">{{ t('servers.editor.label') }}</label>
            <Input
              :id="`${fid}-label`"
              v-model="label"
              size="sm"
              :placeholder="t('servers.editor.labelPlaceholder')"
              :invalid="!!fieldError('label')"
              :aria-describedby="fieldError('label') ? `${fid}-label-err` : undefined"
            />
            <p v-if="fieldError('label')" :id="`${fid}-label-err`" class="text-meta text-destructive">{{ fieldError('label') }}</p>
          </div>
          <!-- Host · User · Port on one row (host wide, port narrow); narrow
               panes put User on its own row below. -->
          <div class="@container">
            <div class="grid grid-cols-[minmax(0,1fr)_6rem] gap-3 @md:grid-cols-[minmax(0,1fr)_minmax(0,0.7fr)_6rem]">
              <div class="space-y-1.5">
                <label :for="`${fid}-host`" :class="labelClass">{{ t('servers.editor.host') }}</label>
                <Input
                  :id="`${fid}-host`"
                  v-model="host"
                  size="sm"
                  :placeholder="t('servers.editor.hostPlaceholder')"
                  class="font-mono"
                  :invalid="!!fieldError('host')"
                  :aria-describedby="fieldError('host') ? `${fid}-host-err` : undefined"
                />
                <p v-if="fieldError('host')" :id="`${fid}-host-err`" class="text-meta text-destructive">{{ fieldError('host') }}</p>
              </div>
              <div class="order-last col-span-full space-y-1.5 @md:order-none @md:col-span-1">
                <label :for="`${fid}-user`" :class="labelClass">{{ t('servers.editor.username') }}</label>
                <Input
                  :id="`${fid}-user`"
                  v-model="username"
                  size="sm"
                  :placeholder="t('servers.editor.usernamePlaceholder')"
                  class="font-mono"
                  :invalid="!!fieldError('username')"
                  :aria-describedby="fieldError('username') ? `${fid}-user-err` : undefined"
                />
                <p v-if="fieldError('username')" :id="`${fid}-user-err`" class="text-meta text-destructive">{{ fieldError('username') }}</p>
              </div>
              <div class="space-y-1.5">
                <label :for="`${fid}-port`" :class="labelClass">{{ t('servers.editor.port') }}</label>
                <Input
                  :id="`${fid}-port`"
                  v-model="port"
                  size="sm"
                  type="number"
                  placeholder="22"
                  class="font-mono"
                  :invalid="!!fieldError('port')"
                  :aria-describedby="fieldError('port') ? `${fid}-port-err` : undefined"
                />
              </div>
            </div>
            <p v-if="fieldError('port')" :id="`${fid}-port-err`" class="mt-1.5 text-meta text-destructive">{{ fieldError('port') }}</p>
          </div>
        </DetailSection>

        <!-- Authentication -->
        <DetailSection :title="t('servers.editor.authentication')">
          <div class="space-y-1.5">
            <SegmentedControl v-model="authMethod" :options="authOptions" class="max-w-md" />
            <p v-if="!isKey" class="flex items-center gap-1 text-2xs text-muted-foreground">
              <AlertCircle class="h-3 w-3 shrink-0" :stroke-width="1.75" />
              {{ t('servers.editor.agentHint') }}
            </p>
          </div>
          <div v-if="isKey" class="space-y-1.5">
            <span :class="labelClass">{{ t('servers.editor.privateKeyFile') }}</span>
            <div class="flex items-center gap-2">
              <div class="flex h-8 min-w-0 flex-1 items-center gap-2 rounded-md border border-border bg-muted/30 px-2.5 text-xs">
                <ShieldCheck
                  v-if="!selectedPrivateKeyName && savedKey === 'keychain'"
                  class="h-3.5 w-3.5 shrink-0 text-muted-foreground"
                  :stroke-width="1.75"
                />
                <KeyRound v-else class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
                <div class="min-w-0 flex-1">
                  <div class="truncate font-mono" :class="privateKeyName ? 'text-foreground' : 'text-muted-foreground'">
                    {{ privateKeyName || privateKeyStateLabel }}
                  </div>
                </div>
                <span
                  v-if="privateKeyName"
                  class="shrink-0 rounded bg-muted px-1.5 py-0.5 text-2xs text-muted-foreground"
                >
                  {{ privateKeyStateLabel }}
                </span>
              </div>
              <Button variant="outline" size="sm" @click="handleChoosePrivateKey">
                <Upload class="h-3.5 w-3.5" :stroke-width="1.75" />
                {{ privateKeyName ? t('servers.editor.change') : t('servers.editor.choose') }}
              </Button>
              <Button
                v-if="privateKeySourcePath"
                variant="ghost"
                size="icon-sm"
                :title="t('servers.editor.clearSelectedKey')"
                :aria-label="t('servers.editor.clearSelectedKey')"
                @click="privateKeySourcePath = ''"
              >
                <X class="h-3.5 w-3.5" :stroke-width="1.75" />
              </Button>
            </div>
            <p v-if="showFingerprint" class="truncate font-mono text-2xs text-muted-foreground" :title="server?.key_fingerprint ?? ''">
              {{ server?.key_fingerprint }}
            </p>
            <p v-if="fieldError('key')" class="text-meta text-destructive">{{ fieldError('key') }}</p>
            <div v-if="canImportKey" class="flex items-center gap-2">
              <p class="min-w-0 flex-1 text-2xs text-muted-foreground">{{ t('servers.editor.externalKeyHint') }}</p>
              <Button variant="outline" size="xs" class="shrink-0" :disabled="importingKey" @click="handleImportKey">
                <Loader2 v-if="importingKey" class="h-3 w-3 animate-spin" :stroke-width="2" />
                <ShieldCheck v-else class="h-3 w-3" :stroke-width="1.75" />
                {{ t('servers.editor.importKey') }}
              </Button>
            </div>
            <p v-else class="text-2xs text-muted-foreground">
              {{ t('servers.editor.keyCopiedHint') }}
            </p>
            <p v-if="showNoPassphraseWarning" class="flex items-start gap-1 text-2xs text-warning">
              <AlertTriangle class="mt-px h-3 w-3 shrink-0" :stroke-width="1.75" />
              {{ t('servers.editor.noPassphraseWarning') }}
            </p>
          </div>
          <div v-if="isKey" class="space-y-1.5">
            <label :for="`${fid}-pass`" :class="labelClass">{{ t('servers.editor.passphrase') }}</label>
            <Input
              :id="`${fid}-pass`"
              v-model="passphrase"
              size="sm"
              type="password"
              :placeholder="hasStoredPassphrase ? t('servers.editor.passphraseUnchanged') : t('servers.editor.passphraseOptional')"
              class="font-mono"
            />
            <p class="text-2xs text-muted-foreground">
              {{ t('servers.editor.passphraseHint') }}
            </p>
          </div>
        </DetailSection>

        <!-- Tags -->
        <DetailSection :title="t('servers.editor.tags')" :hint="t('servers.detail.tagsHint')">
          <div
            class="flex min-h-8 flex-wrap items-center gap-1 rounded-md border border-border bg-background px-1.5 py-1 focus-within:ring-1 focus-within:ring-ring"
          >
            <span
              v-for="tag in tags"
              :key="tag"
              class="flex items-center gap-0.5 rounded bg-muted py-0.5 pl-1.5 pr-0.5 text-meta"
            >
              {{ tag }}
              <button
                type="button"
                class="relative flex h-4 w-4 cursor-pointer items-center justify-center rounded text-muted-foreground hover:bg-accent hover:text-foreground before:absolute before:-inset-1"
                :title="t('common.remove')"
                :aria-label="t('common.remove')"
                @click="removeTag(tag)"
              >
                <X class="h-2.5 w-2.5" :stroke-width="2" />
              </button>
            </span>
            <input
              v-model="tagInput"
              class="h-6 min-w-24 flex-1 bg-transparent px-1 text-xs outline-none placeholder:text-muted-foreground"
              :placeholder="tags.length ? '' : t('servers.detail.tagsPlaceholder')"
              @keydown="onTagKeydown"
              @blur="commitTagInput"
            >
          </div>
        </DetailSection>
      </div>
    </div>
  </section>
</template>
