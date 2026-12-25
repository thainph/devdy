<script setup lang="ts">
// Right pane of the MCP servers screen for a user server (or a new draft):
// header with the live name, meta (transport · enabled · added) and actions
// laid out like SkillDetail (Save · ⋯ with export / duplicate / delete), then a
// Status section (enabled switch + Test connection) and the form in flat sections.
//
// Props-only (no store, no Tauri): the desktop wraps it in McpServerDetail, the
// Remote Control web layout in its MCP pane. The web-only props lock what the
// Host keeps desktop-only; left out, the pane is the desktop's.
//
// A saved server's enable/disable applies at once (like the sidebar's power
// button), so it is not part of the dirty check; on a draft it is a form field.
// Secret VALUEs are write-only: stored keys come back without values, a blank
// value on a stored key keeps it (see lib/mcpRows toSecretEntries).
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  AlertCircle, AlertTriangle, CheckCircle2, Copy, Download, Loader2, Lock, MoreHorizontal, Plug, Plus, Trash2, X, XCircle,
} from 'lucide-vue-next'
import {
  AppSelect, Badge, Banner, Button, DropdownItem, DropdownMenu, DropdownSeparator, Input, SegmentedControl, ToggleSwitch, Textarea,
  type SegmentedOption,
} from '@/components/ui'
import DetailHeader from '@/components/listDetail/DetailHeader.vue'
import DetailSection from '@/components/listDetail/DetailSection.vue'
import { useToast } from '@/composables/useToast'
import {
  blankForm,
  formFromServer,
  formPayload,
  formSnapshot,
  isRemote,
  validateForm,
  validateTarget,
  type FormError,
  type McpForm,
  type McpServerFull,
  type McpServerPayload,
  type McpTestPayload,
  type McpTestResult,
  type McpTransport,
} from '@/lib/mcpRows'
import { mcpBrowserBadge, type BrowserMcpServerStatus } from '@/lib/devdyBrowser'

const props = withDefaults(
  defineProps<{
    /** null = a new draft. */
    server: McpServerFull | null
    /** A draft's prefill (Duplicate). */
    seed?: McpForm | null
    defaultIsCodex: boolean
    /** The enabled switch is being applied. */
    toggling: boolean
    /** Save a draft; resolves with the new server's id. */
    create: (payload: McpServerPayload) => Promise<string>
    /** Save an edited server; resolves with the saved server. */
    update: (payload: McpServerPayload & { id: string }) => Promise<McpServerFull>
    test: (payload: McpTestPayload) => Promise<McpTestResult>
    /** Set a saved stdio server's lazy-start override (null = automatic);
     * absent = the control isn't shown (Remote Control web). */
    setLazy?: ((id: string, lazy: boolean | null) => Promise<McpServerFull>) | null
    /** How sessions launch this server w.r.t. Devdy Browser (`browser_mcp_status`); null = not known / not shown. */
    browser?: BrowserMcpServerStatus | null
    // ── Remote Control web only ──
    /** Why the transport / command / args / URL of a saved server can't be
     * edited here (they stay read-only); null = editable. */
    targetLockedReason?: string | null
    /** A draft's transports (the rest are added elsewhere); all by default. */
    draftTransports?: McpTransport[]
    /** Shown under the transport of a draft limited by `draftTransports`. */
    draftTransportHint?: string | null
    /** Whether a stored key has a value (the "stored" badge); all by default. */
    hasValue?: (key: string) => boolean
    /** ⋯ menu items shown but locked, with why. */
    lockedActions?: Partial<Record<'export' | 'duplicate', string>>
    /** Why Test is off for a draft (null = it tests the form as filled). */
    draftTestLockedReason?: string | null
  }>(),
  {
    seed: null,
    setLazy: null,
    browser: null,
    targetLockedReason: null,
    draftTransports: () => ['stdio', 'http', 'sse'],
    draftTransportHint: null,
    hasValue: () => true,
    lockedActions: () => ({}),
    draftTestLockedReason: null,
  },
)

const emit = defineEmits<{
  /** Saved; a created server reports its new id. */
  saved: [id: string]
  toggleEnabled: []
  export: []
  duplicate: []
  delete: []
}>()

const { t, locale } = useI18n()
const { toast } = useToast()
const isNew = computed(() => props.server === null)

const form = ref<McpForm>(
  props.server ? formFromServer(props.server) : { ...blankForm(props.draftTransports[0]), ...props.seed },
)
// A draft compares against a blank form, so a prefilled one can be saved at once.
const baseline = ref(formSnapshot(props.server ? formFromServer(props.server) : blankForm(), isNew.value))

const dirty = computed(() => formSnapshot(form.value, isNew.value) !== baseline.value)

const saving = ref(false)
const testing = ref(false)
const testResult = ref<McpTestResult | null>(null)
const validationError = ref<string | null>(null)

const remote = computed(() => isRemote(form.value.transport))
/** "via Devdy Browser" / "skipped: <reason>" for a Playwright server; null otherwise. */
const browserBadge = computed(() => mcpBrowserBadge(props.browser))
const browserBadgeLabel = computed(() => {
  const b = browserBadge.value
  if (!b) return ''
  if (b.kind === 'via') return t('devdyBrowser.mcp.via')
  const reason = b.reason
    ? t(`devdyBrowser.mcp.reasons.${b.reason}`)
    : b.rawReason || t('devdyBrowser.mcp.unknownReason')
  return t('devdyBrowser.mcp.skipped', { reason })
})
const isSse = computed(() => form.value.transport === 'sse')

// Lazy start (saved stdio servers): 'auto' follows the command (runtimes like
// npx / uvx are started on first use, native binaries every run).
type LazyMode = 'auto' | 'on' | 'off'
const lazyMode = ref<LazyMode>('auto')
watch(
  () => props.server?.lazy,
  (v) => (lazyMode.value = v == null ? 'auto' : v ? 'on' : 'off'),
  { immediate: true },
)
const lazySaving = ref(false)
const showLazy = computed(
  () => !!props.setLazy && !!props.server && props.server.transport === 'stdio' && form.value.transport === 'stdio',
)
const lazyOptions = computed<SegmentedOption<LazyMode>[]>(() => [
  {
    value: 'auto',
    label: t('mcp.detail.lazy.auto', {
      mode: t(props.server?.lazy_auto ? 'mcp.detail.lazy.onShort' : 'mcp.detail.lazy.offShort'),
    }),
  },
  { value: 'on', label: t('mcp.detail.lazy.on') },
  { value: 'off', label: t('mcp.detail.lazy.off') },
])
async function onLazyChange(mode: LazyMode) {
  const server = props.server
  if (!server || !props.setLazy || mode === lazyMode.value) return
  const prev = lazyMode.value
  lazyMode.value = mode
  lazySaving.value = true
  try {
    await props.setLazy(server.id, mode === 'auto' ? null : mode === 'on')
  } catch (e) {
    lazyMode.value = prev
    toast.error(t('mcp.detail.lazy.failed', { error: errorMessage(e) }))
  } finally {
    lazySaving.value = false
  }
}
/** The switch shows the saved state for a server, the draft's own otherwise. */
const enabled = computed(() => props.server?.enabled ?? form.value.enabled)

// stdio (local process) / http (remote) / sse (remote) are technical protocol
// tokens and stay verbatim.
const TRANSPORT_OPTIONS = [
  { value: 'stdio', label: 'stdio (local process)' },
  { value: 'http', label: 'http (remote)' },
  { value: 'sse', label: 'sse (remote)' },
]
const transportOptions = computed(() =>
  isNew.value ? TRANSPORT_OPTIONS.filter((o) => props.draftTransports.includes(o.value as McpTransport)) : TRANSPORT_OPTIONS,
)
/** A saved server's target fields are read-only here. */
const targetLocked = computed(() => !isNew.value && !!props.targetLockedReason)
const testLockedReason = computed(() => (isNew.value ? props.draftTestLockedReason : null))

function seedFrom(server: McpServerFull) {
  form.value = formFromServer(server)
  baseline.value = formSnapshot(form.value, false)
}

// The store refetched (a sidebar toggle, a save, a refresh): follow it unless
// the user is mid-edit — then only the enabled state, which isn't theirs.
watch(
  () => props.server,
  (server) => {
    if (!server) return
    if (dirty.value) form.value.enabled = server.enabled
    else seedFrom(server)
  },
)

/** A failed save / test: the desktop's invoke rejects with a string, the web's with an Error. */
function errorMessage(e: unknown): string {
  return e instanceof Error ? e.message : String(e)
}

function errorText(err: FormError): string {
  return t(`mcp.editor.validation.${err.key}`, err.params ?? {})
}

function toggleEnabled() {
  if (isNew.value) form.value.enabled = !form.value.enabled
  else emit('toggleEnabled')
}

function addEnvRow() {
  form.value.envRows.push({ key: '', value: '', existing: false })
}
function addHeaderRow() {
  form.value.headerRows.push({ key: '', value: '', existing: false })
}

// Tests the form as currently filled in — no save needed, new or existing.
async function handleTest() {
  const err = validateTarget(form.value)
  if (err) {
    testResult.value = { ok: false, message: errorText(err) }
    return
  }
  if (testLockedReason.value) return
  testing.value = true
  testResult.value = null
  const p = formPayload(form.value)
  try {
    testResult.value = await props.test({
      // Lets omitted secret VALUEs fall back to the stored ones.
      id: props.server?.id,
      transport: p.transport,
      command: p.command,
      args: p.args,
      url: p.url,
      env: p.env,
      headers: p.headers,
    })
  } catch (e) {
    testResult.value = { ok: false, message: errorMessage(e) }
  } finally {
    testing.value = false
  }
}

async function save() {
  if (!dirty.value || saving.value) return
  const err = validateForm(form.value)
  if (err) {
    validationError.value = errorText(err)
    return
  }
  validationError.value = null
  saving.value = true
  try {
    const payload = formPayload(form.value)
    if (props.server) {
      const saved = await props.update({ ...payload, id: props.server.id, enabled: props.server.enabled })
      // Typed secret values are stored now: back to key-only rows.
      seedFrom(saved)
      emit('saved', saved.id)
    } else {
      const id = await props.create(payload)
      baseline.value = formSnapshot(form.value, true)
      emit('saved', id)
    }
    toast.success(t('mcp.editor.toast.saved'))
  } catch (e) {
    toast.error(errorMessage(e))
  } finally {
    saving.value = false
  }
}

const meta = computed(() => {
  const parts = [form.value.transport, enabled.value ? t('mcp.editor.enabled') : t('mcp.editor.disabled')]
  parts.push(
    props.server
      ? t('mcp.detail.addedOn', {
          date: new Date(props.server.created_at).toLocaleDateString(locale.value, {
            month: 'short',
            day: 'numeric',
            year: 'numeric',
          }),
        })
      : t('mcp.detail.notSaved'),
  )
  return parts.join(' · ')
})

function onKeydown(e: KeyboardEvent) {
  if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 's') {
    e.preventDefault()
    void save()
  }
}

defineExpose({ dirty })
</script>

<template>
  <section class="flex min-w-0 flex-1 flex-col" @keydown="onKeydown">
    <DetailHeader :title="form.name.trim() || (server?.name ?? '')" :placeholder="t('mcp.editor.newTitle')">
      <template #meta>
        {{ meta }}<template v-if="isSse && defaultIsCodex">
          ·
          <span class="font-medium text-warning" :title="t('mcp.list.claudeOnlyTitle')">
            {{ t('mcp.list.claudeOnly') }}
          </span>
        </template>
      </template>
      <template #actions>
        <Button size="sm" :disabled="!dirty || saving" :title="t('mcp.detail.saveHint')" @click="save">
          {{ saving ? t('mcp.editor.saving') : t('common.save') }}
        </Button>
        <DropdownMenu v-if="server" align="right">
          <template #trigger>
            <Button variant="outline" size="icon" :title="t('mcp.detail.moreActions')" :aria-label="t('mcp.detail.moreActions')">
              <MoreHorizontal class="h-3.5 w-3.5" :stroke-width="1.75" />
            </Button>
          </template>
          <DropdownItem :disabled="!!lockedActions.export" :title="lockedActions.export" @click="emit('export')">
            <Download class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('mcp.list.exportTitle') }}
          </DropdownItem>
          <DropdownItem :disabled="!!lockedActions.duplicate" :title="lockedActions.duplicate" @click="emit('duplicate')">
            <Copy class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('mcp.detail.duplicate') }}
          </DropdownItem>
          <DropdownSeparator />
          <DropdownItem variant="destructive" @click="emit('delete')">
            <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('common.delete') }}
          </DropdownItem>
        </DropdownMenu>
      </template>
    </DetailHeader>

    <Banner
      v-if="validationError"
      tone="warning"
      :icon="AlertCircle"
      class="shrink-0 rounded-none border-x-0 border-t-0 px-3 text-xs"
    >
      <p class="truncate" :title="validationError">{{ validationError }}</p>
    </Banner>

    <div class="min-h-0 flex-1 overflow-y-auto px-5">
      <div class="max-w-xl">
        <!-- Status: the enabled switch (a saved server applies at once) and Test
             connection, which tests the form as filled in. -->
        <DetailSection :title="t('mcp.detail.status')">
          <div class="flex items-center gap-3">
            <div class="min-w-0 flex-1">
              <div class="text-xs font-medium">{{ enabled ? t('mcp.editor.enabled') : t('mcp.editor.disabled') }}</div>
              <p class="text-meta text-muted-foreground">{{ t(isNew ? 'mcp.detail.enabledHintDraft' : 'mcp.detail.enabledHint') }}</p>
            </div>
            <ToggleSwitch
              :checked="enabled"
              :loading="toggling"
              :label="enabled ? t('mcp.list.disable') : t('mcp.list.enable')"
              @toggle="toggleEnabled"
            />
          </div>
          <div class="flex items-center gap-3">
            <div class="min-w-0 flex-1">
              <div class="text-xs font-medium">{{ t('mcp.editor.testConnection') }}</div>
              <p class="text-meta text-muted-foreground">{{ t('mcp.detail.testHint') }}</p>
            </div>
            <Button
              variant="outline"
              size="xs"
              class="shrink-0"
              :disabled="testing || !!testLockedReason"
              :title="testLockedReason ?? undefined"
              @click="handleTest"
            >
              <Loader2 v-if="testing" class="h-3 w-3 animate-spin" :stroke-width="2" />
              <Plug v-else class="h-3 w-3" :stroke-width="1.75" />
              {{ testing ? t('mcp.editor.testing') : t('mcp.detail.test') }}
            </Button>
          </div>
          <!-- Test connection result -->
          <Banner
            v-if="testResult"
            :tone="testResult.ok ? 'success' : 'destructive'"
            :icon="testResult.ok ? CheckCircle2 : XCircle"
          >
            {{ testResult.message }}
            <template #actions>
              <Button
                variant="ghost"
                size="icon-xs"
                :title="t('mcp.detail.dismiss')"
                :aria-label="t('mcp.detail.dismiss')"
                @click="testResult = null"
              >
                <X class="h-3 w-3" :stroke-width="2" />
              </Button>
            </template>
          </Banner>
        </DetailSection>

        <!-- Devdy Browser: whether sessions attach this Playwright server to the shared browser -->
        <DetailSection
          v-if="browserBadge"
          :title="t('devdyBrowser.mcp.title')"
          :hint="t(browserBadge.kind === 'via' ? 'devdyBrowser.mcp.viaHint' : 'devdyBrowser.mcp.skippedHint')"
        >
          <div>
            <Badge size="xs" :tone="browserBadge.tone" :title="browserBadge.rawReason || undefined">
              {{ browserBadgeLabel }}
            </Badge>
          </div>
        </DetailSection>

        <DetailSection :title="t('mcp.editor.general')" :hint="t('mcp.detail.generalHint')">
          <div class="space-y-1.5">
            <label class="text-meta font-medium text-muted-foreground">{{ t('mcp.editor.name') }}</label>
            <Input v-model="form.name" size="sm" :placeholder="t('mcp.editor.namePlaceholder')" class="font-mono" />
          </div>
          <div class="space-y-1.5">
            <label class="text-meta font-medium text-muted-foreground">{{ t('mcp.editor.description') }}</label>
            <Input v-model="form.description" size="sm" :placeholder="t('mcp.editor.descriptionPlaceholder')" />
          </div>
          <div class="space-y-1.5">
            <label class="text-meta font-medium text-muted-foreground">{{ t('mcp.editor.transport') }}</label>
            <AppSelect
              size="sm"
              :model-value="form.transport"
              :options="transportOptions"
              :disabled="targetLocked"
              @update:model-value="(v: string) => (form.transport = v as McpTransport)"
            />
            <p v-if="isNew && draftTransportHint" class="text-2xs text-muted-foreground">{{ draftTransportHint }}</p>
            <p v-if="isSse" class="flex items-center gap-1 text-2xs text-warning">
              <AlertTriangle class="h-3 w-3 shrink-0" :stroke-width="1.75" />
              {{ t('mcp.editor.sseWarning') }}
            </p>
          </div>
        </DetailSection>

        <!-- stdio: the process to spawn -->
        <template v-if="!remote">
          <DetailSection :title="t('mcp.editor.process')">
            <p v-if="targetLocked" class="flex items-center gap-1 text-2xs text-muted-foreground" data-testid="mcp-target-locked">
              <Lock class="h-3 w-3 shrink-0" :stroke-width="1.75" />
              {{ targetLockedReason }}
            </p>
            <div class="space-y-1.5">
              <label class="text-meta font-medium text-muted-foreground">{{ t('mcp.editor.command') }}</label>
              <Input
                v-model="form.command"
                size="sm"
                :placeholder="t('mcp.editor.commandPlaceholder')"
                class="font-mono"
                :readonly="targetLocked"
                :disabled="targetLocked"
              />
            </div>
            <div class="space-y-1.5">
              <label class="text-meta font-medium text-muted-foreground">{{ t('mcp.editor.args') }}</label>
              <Textarea
                v-model="form.argsText"
                rows="3"
                placeholder="-y&#10;@modelcontextprotocol/server-filesystem"
                class="font-mono"
                :readonly="targetLocked"
                :disabled="targetLocked"
              />
            </div>
          </DetailSection>

          <DetailSection v-if="showLazy" :title="t('mcp.detail.lazy.title')" :hint="t('mcp.detail.lazy.hint')">
            <SegmentedControl
              :model-value="lazyMode"
              :options="lazyOptions"
              :stretch="false"
              :class="lazySaving ? 'pointer-events-none opacity-60' : undefined"
              data-testid="mcp-lazy"
              @update:model-value="onLazyChange"
            />
          </DetailSection>

          <DetailSection :title="t('mcp.editor.environment')" :hint="t('mcp.detail.secretsHint')">
            <template #actions>
              <Button variant="outline" size="xs" @click="addEnvRow">
                <Plus class="h-3 w-3" :stroke-width="2" />
                {{ t('common.add') }}
              </Button>
            </template>
            <div v-if="form.envRows.length === 0" class="text-meta text-muted-foreground">{{ t('mcp.editor.noEnv') }}</div>
            <div v-for="(row, i) in form.envRows" :key="i" class="flex items-center gap-1.5">
              <Input v-model="row.key" size="sm" :placeholder="t('mcp.editor.keyPlaceholder')" class="flex-1 font-mono" />
              <Input
                v-model="row.value"
                size="sm"
                type="password"
                autocomplete="off"
                :placeholder="row.existing ? t('mcp.editor.unchangedPlaceholder') : t('mcp.editor.valuePlaceholder')"
                class="flex-1 font-mono"
              />
              <Badge v-if="row.existing && hasValue(row.key)" tone="neutral" size="xs" class="shrink-0" :title="t('mcp.editor.storedTitle')">
                {{ t('mcp.editor.stored') }}
              </Badge>
              <Button
                variant="destructive-ghost"
                size="icon-sm"
                class="shrink-0"
                :title="t('common.remove')"
                :aria-label="t('common.remove')"
                @click="form.envRows.splice(i, 1)"
              >
                <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
              </Button>
            </div>
          </DetailSection>
        </template>

        <!-- http / sse: the endpoint -->
        <template v-else>
          <DetailSection :title="t('mcp.editor.endpoint')">
            <p v-if="targetLocked" class="flex items-center gap-1 text-2xs text-muted-foreground" data-testid="mcp-target-locked">
              <Lock class="h-3 w-3 shrink-0" :stroke-width="1.75" />
              {{ targetLockedReason }}
            </p>
            <div class="space-y-1.5">
              <label class="text-meta font-medium text-muted-foreground">{{ t('mcp.editor.url') }}</label>
              <Input
                v-model="form.url"
                size="sm"
                :placeholder="t('mcp.editor.urlPlaceholder')"
                class="font-mono"
                :readonly="targetLocked"
                :disabled="targetLocked"
              />
            </div>
          </DetailSection>

          <DetailSection :title="t('mcp.editor.headers')" :hint="t('mcp.detail.secretsHint')">
            <template #actions>
              <Button variant="outline" size="xs" @click="addHeaderRow">
                <Plus class="h-3 w-3" :stroke-width="2" />
                {{ t('common.add') }}
              </Button>
            </template>
            <div v-if="form.headerRows.length === 0" class="text-meta text-muted-foreground">{{ t('mcp.editor.noHeaders') }}</div>
            <div v-for="(row, i) in form.headerRows" :key="i" class="flex items-center gap-1.5">
              <Input v-model="row.key" size="sm" :placeholder="t('mcp.editor.authorizationPlaceholder')" class="flex-1 font-mono" />
              <Input
                v-model="row.value"
                size="sm"
                type="password"
                autocomplete="off"
                :placeholder="row.existing ? t('mcp.editor.unchangedPlaceholder') : t('mcp.editor.valuePlaceholder')"
                class="flex-1 font-mono"
              />
              <Badge v-if="row.existing && hasValue(row.key)" tone="neutral" size="xs" class="shrink-0" :title="t('mcp.editor.storedTitle')">
                {{ t('mcp.editor.stored') }}
              </Badge>
              <Button
                variant="destructive-ghost"
                size="icon-sm"
                class="shrink-0"
                :title="t('common.remove')"
                :aria-label="t('common.remove')"
                @click="form.headerRows.splice(i, 1)"
              >
                <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
              </Button>
            </div>
          </DetailSection>
        </template>
      </div>
    </div>
  </section>
</template>
