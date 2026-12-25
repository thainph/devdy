<script setup lang="ts">
// MCP servers, Notes-style master-detail:
//
//   ┌ sidebar: MCP n · + New · ⋯ (import)  │ detail: name / transport · enabled │
//   │ search (type · sort · folders menu)  │ · added   [switch][Test][Save][⋯]  │
//   │ My MCP (built-ins, then servers) ·   │ General / Process+Environment or   │
//   │ claude.ai connectors folders         │ Endpoint+Headers                   │
//   └──────────────────────────────────────┴────────────────────────────────────┘
//
// Two folders: the user's own MCP (each row with its transport chip and an
// on/off switch) and the claude.ai connectors (not-connected ones folded into
// a sub-folder); the search menu's Type section narrows to one transport. The
// built-in native servers are rows too, with a read-only pane.
//
// Selection lives in the URL (`?id=` a server or a `builtin:` / `connector:`
// row, `?new=1` a blank draft) — never anything secret.
import { computed, onMounted, ref, watch } from 'vue'
import { FLAT_GROUP, type ListSort } from '@/lib/listGroups'
import type { ListFilterDef, ListFilterValues } from '@/lib/listSidebarView'
import { useI18n } from 'vue-i18n'
import { useRoute, useRouter } from 'vue-router'
import { invoke } from '@tauri-apps/api/core'
import { open, save } from '@tauri-apps/plugin-dialog'
import { Plus, Server, Upload } from 'lucide-vue-next'
import { Button, DropdownItem, ToggleSwitch } from '@/components/ui'
import { provideListPane } from '@/composables/useListPane'
import ListDetailSidebar from '@/components/listDetail/ListDetailSidebar.vue'
import DetailEmpty from '@/components/listDetail/DetailEmpty.vue'
import McpServerDetail from '@/components/mcp/McpServerDetail.vue'
import McpInfoDetail from '@/components/mcp/McpInfoDetail.vue'
import McpRowContent from '@/components/mcp/McpRowContent.vue'
import UnconnectedConnectors from '@/components/mcp/UnconnectedConnectors.vue'
import { useActivatedRefresh } from '@/composables/useActivatedRefresh'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'
import { useMcpServersStore, type McpServer } from '@/stores/mcpServers'
import { useAppSettingsStore } from '@/stores/appSettings'
import {
  BUILTIN_PREFIX,
  DEVDY_TOOL_GROUPS,
  builtinState,
  builtinTone,
  builtinRow,
  compareMcpRows,
  connectorRow,
  connectorIdFromRowId,
  CONNECTOR_PREFIX,
  copyName,
  duplicateForm,
  formFromServer,
  groupMcpRows,
  isUnconnected,
  mcpRowType,
  MCP_TYPES,
  GROUP_BUILTIN,
  GROUP_CONNECTOR,
  matchesMcpRow,
  serverRow,
  type BuiltinInfo,
  type McpForm,
  type McpRow,
} from '@/lib/mcpRows'
import { connectorErrorCode, type ConnectorAccess, type ConnectorErrorCode } from '@/lib/claudeConnectors'
import { useClaudeConnectorsStore } from '@/stores/claudeConnectors'
import ClaudeConnectorDetail from '@/components/mcp/ClaudeConnectorDetail.vue'
import ConnectorGroupBar from '@/components/mcp/ConnectorGroupBar.vue'

// Named explicitly: <KeepAlive :include> in App.vue matches on component name,
// and an inferred name is a build detail that minification can change.
defineOptions({ name: 'McpServersView' })

const route = useRoute()
const router = useRouter()
const store = useMcpServersStore()
const appSettings = useAppSettingsStore()
const connectorStore = useClaudeConnectorsStore()
const { confirm } = useConfirm()
const { toast } = useToast()
// The list column hides per screen (⌘B) and with Focus (⌘.).
provideListPane('mcp', { autoHide: true })
const { t } = useI18n()

const deletingId = ref<string | null>(null)
const togglingId = ref<string | null>(null)
const importing = ref(false)

// ── Built-in native servers ─────────────────────────────────────────────────

// Built-in servers are injected at run launch (not stored servers): switched
// on/off app-wide here (`mcp_builtin_<name>_enabled`) and per project in the
// project's MCP tab — never deleted.
function builtinOn(name: string): boolean {
  const key = `mcp_builtin_${name}_enabled` as 'mcp_builtin_devdy_enabled' | 'mcp_builtin_google_enabled'
  return appSettings.settings?.[key] !== 'false'
}

// The Google-backed built-in is injected at run launch only when an OAuth client
// is configured AND at least one account is connected (mirrors the backend
// `with_builtin_google` gate). Fetch that status so its row reflects it.
const googleAccountCount = ref(0)
const googleHasClient = ref(false)
async function loadGoogleStatus() {
  try {
    const accounts = await invoke<unknown[]>('list_google_accounts')
    googleAccountCount.value = Array.isArray(accounts) ? accounts.length : 0
    googleHasClient.value = (await invoke<{ has_client: boolean }>('google_client_status')).has_client
  } catch {
    googleAccountCount.value = 0
    googleHasClient.value = false
  }
}

interface Builtin extends BuiltinInfo {
  description: string
  status: string
  enabled: boolean
  /** Settings section that sets it up (accounts), if any. */
  section?: string
  toolGroups?: string[]
}

const builtins = computed<Builtin[]>(() => {
  const google = { hasClient: googleHasClient.value, accounts: googleAccountCount.value }
  const devdyOn = builtinOn('devdy')
  const devdyState = builtinState('devdy', devdyOn, google)
  const devdy: Builtin = {
    name: 'devdy',
    tools: 'mcp__devdy__*',
    tone: builtinTone(devdyState),
    status: t(`mcp.list.builtin.${devdyState}`),
    description: t('mcp.list.builtin.description', { tools: 'mcp__devdy__*' }),
    enabled: devdyOn,
    toolGroups: DEVDY_TOOL_GROUPS,
  }
  const googleOn = builtinOn('google')
  const googleState = builtinState('google', googleOn, google)
  const googleRow: Builtin = {
    name: 'google',
    tools: 'mcp__google__*',
    tone: builtinTone(googleState),
    status: t(`mcp.list.builtin.${googleState}`),
    description: t('mcp.list.builtin.googleDescription', { tools: 'mcp__google__*' }),
    enabled: googleOn,
    section: 'google',
  }
  return [devdy, googleRow]
})

// ── Sidebar rows ────────────────────────────────────────────────────────────

const search = ref('')
/** `type`: '' = all types, else a row type (see mcpRowType). */
const filters = ref<ListFilterValues>({ type: '' })

function typeLabel(type: string): string {
  return t(`mcp.list.groups.${type}`)
}

const allRows = computed<McpRow[]>(() => [
  ...builtins.value.map((b) => builtinRow(b, b.description)),
  ...(connectorStore.list?.connectors ?? []).map(connectorRow),
  ...store.items.map(serverRow),
])

/** Built-in, connectors (this screen only, not on the web), then the rest. */
const TYPES = MCP_TYPES.flatMap((type) => (type === GROUP_BUILTIN ? [type, GROUP_CONNECTOR] : [type]))

const filterDefs = computed<ListFilterDef[]>(() => {
  const counts = new Map<string, number>()
  for (const r of allRows.value) counts.set(mcpRowType(r), (counts.get(mcpRowType(r)) ?? 0) + 1)
  return [{
    key: 'type',
    title: t('listPane.filterType'),
    options: TYPES.map((type) => ({ value: type, label: typeLabel(type), count: counts.get(type) ?? 0 })),
  }]
})

const shownRows = computed(() =>
  allRows.value.filter((r) =>
    (!filters.value.type || mcpRowType(r) === filters.value.type) && matchesMcpRow(r, search.value)),
)
/** The connector folder stays without rows (none yet, or a failed refresh), but not among search results. */
const showConnectors = computed(() =>
  (!filters.value.type || filters.value.type === GROUP_CONNECTOR)
  && (!search.value.trim() || shownRows.value.some((r) => r.kind === 'connector')),
)

const groups = computed(() =>
  groupMcpRows(
    shownRows.value.filter((r) => !isUnconnected(r)),
    {
      mine: t('mcp.list.groups.mine'),
      connector: showConnectors.value ? t('mcp.list.groups.connector') : undefined,
    },
  ),
)
/** Connectors not signed in to on claude.ai: folded into their own sub-folder. */
const unconnectedRows = computed(() => shownRows.value.filter(isUnconnected).sort(compareMcpRows))

const sorts = computed<ListSort<McpRow>[]>(() => [
  { value: 'name', label: t('common.sortByName'), compare: compareMcpRows },
])

/** The row's on/off switch (built-ins and the user's servers). */
function rowSwitch(row: McpRow): { on: boolean; toggle: () => void } | null {
  if (row.kind === 'server') {
    const server = store.items.find((s) => s.id === row.id)
    return server ? { on: server.enabled, toggle: () => void handleToggleEnabled(server) } : null
  }
  if (row.kind === 'builtin') {
    const b = builtins.value.find((x) => x.name === row.name)
    return b ? { on: b.enabled, toggle: () => void handleToggleBuiltin(b) } : null
  }
  return null
}

// The MCP list is global (not project-scoped). Codex supports stdio and
// streamable HTTP; legacy SSE remains Claude-only.
const defaultIsCodex = computed(() => appSettings.settings?.default_engine === 'codex')

// ── Selection (URL query) ───────────────────────────────────────────────────

const selectedId = ref<string | null>(null)
const isNew = ref(false)
/** Bumped by "+ New" so a fresh draft remounts the pane. */
const draftKey = ref(0)
/** A draft's prefill (Duplicate); kept in memory, never in the URL. */
const draftSeed = ref<McpForm | null>(null)
const detailRef = ref<InstanceType<typeof McpServerDetail> | null>(null)

function queryToString(q: { id: string | null; isNew: boolean }): string {
  return q.isNew ? 'new' : q.id ?? ''
}

/** Puts the selection in the URL; the refs change first so the watcher below sees no news. */
function setSelection(id: string | null, draft = false) {
  selectedId.value = draft ? null : id
  isNew.value = draft
  if (!draft) draftSeed.value = null
  router.replace({ path: '/mcp', query: draft ? { new: '1' } : id ? { id } : {} }).catch(() => {})
}

function restoreQuery() {
  router
    .replace({ path: '/mcp', query: isNew.value ? { new: '1' } : selectedId.value ? { id: selectedId.value } : {} })
    .catch(() => {})
}

// KeepAlive keeps this view alive on other routes: only /mcp's own query
// drives the selection. A bare /mcp (the nav link) restores the current one; a
// different ?id= / ?new=1 from outside (e.g. an old editor URL) asks first
// when there are unsaved edits.
watch(
  () => [route.name, route.query.id, route.query.new],
  async () => {
    if (route.name !== 'mcp') return
    const id = typeof route.query.id === 'string' && route.query.id ? route.query.id : null
    const incoming = { id, isNew: !id && route.query.new === '1' }
    const current = { id: selectedId.value, isNew: isNew.value }
    if (!incoming.id && !incoming.isNew) {
      if (current.id || current.isNew) restoreQuery()
      return
    }
    if (queryToString(incoming) === queryToString(current)) return
    if (!(await confirmDiscard())) {
      restoreQuery()
      return
    }
    if (incoming.isNew) draftKey.value++
    selectedId.value = incoming.id
    isNew.value = incoming.isNew
    if (!incoming.isNew) draftSeed.value = null
  },
  { immediate: true },
)

const selectedServer = computed(() => store.items.find((s) => s.id === selectedId.value) ?? null)
const selectedRow = computed(() => allRows.value.find((r) => r.id === selectedId.value) ?? null)
const selectedConnector = computed(() => {
  if (!selectedRow.value || selectedRow.value.kind !== 'connector') return null
  const realId = connectorIdFromRowId(selectedRow.value.id)
  return connectorStore.list?.connectors.find((c) => c.id === realId) ?? null
})
const selectedBuiltin = computed(() =>
  selectedRow.value?.kind === 'builtin' ? builtins.value.find((b) => b.name === selectedRow.value?.name) ?? null : null,
)

/** Leaving unsaved edits takes a confirm; true = go ahead. */
async function confirmDiscard(): Promise<boolean> {
  if (!detailRef.value?.dirty) return true
  return confirm({
    title: t('mcp.detail.confirmDiscard.title'),
    message: t('mcp.detail.confirmDiscard.message'),
    confirmLabel: t('mcp.detail.confirmDiscard.confirm'),
  })
}

async function select(id: string) {
  if (id === selectedId.value && !isNew.value) return
  if (!(await confirmDiscard())) return
  setSelection(id)
}

/** Opens a blank (or prefilled) draft; false = the user kept their edits. */
async function startNew(seed: McpForm | null = null): Promise<boolean> {
  if (!(await confirmDiscard())) return false
  draftKey.value++
  setSelection(null, true)
  draftSeed.value = seed
  return true
}

// The selected row vanished (deleted elsewhere): clear the selection once the
// store has settled.
watch(
  () => [store.loading, allRows.value, connectorStore.loading] as const,
  ([loading]) => {
    if (loading || route.name !== 'mcp' || !selectedId.value) return
    // A connector's row may still be on its way.
    if (selectedId.value.startsWith(CONNECTOR_PREFIX) && (!connectorStore.list || connectorStore.loading)) return
    if (!selectedRow.value) setSelection(null)
  },
)

// ── Data ────────────────────────────────────────────────────────────────────

/** Why the last change was refused: per connector, and for "Set all". */
const accessErrors = ref<Record<string, ConnectorErrorCode | null>>({})
const setAllError = ref<ConnectorErrorCode | null>(null)
let accessAttempt = 0

async function handleConnectorAccess(access: ConnectorAccess) {
  const id = selectedConnector.value?.id
  if (!id) return
  const attempt = ++accessAttempt
  accessErrors.value[id] = null
  try {
    await connectorStore.setAccess(id, access)
    if (attempt === accessAttempt) accessErrors.value[id] = null
  } catch (e) {
    accessErrors.value[id] = connectorErrorCode(e)
  }
}

async function handleSetAll(access: ConnectorAccess) {
  setAllError.value = null
  accessErrors.value = {}
  try {
    await connectorStore.setAll(access)
  } catch (e) {
    setAllError.value = connectorErrorCode(e)
  }
}

function refresh() {
  void store.fetchServers()
  void loadGoogleStatus()
  void connectorStore.fetchConnectors()
}

onMounted(() => {
  store.fetchServers()
  appSettings.ensureLoaded()
  loadGoogleStatus()
  connectorStore.fetchConnectors()
})

// Cached by <KeepAlive> (App.vue): onMounted fires once for the app's whole
// lifetime, so re-show the screen with fresh data instead of whatever it read
// the very first time.
useActivatedRefresh(refresh)

// ── Actions ─────────────────────────────────────────────────────────────────

async function handleImport() {
  const selected = await open({
    multiple: false,
    filters: [{ name: 'MCP Server', extensions: ['json'] }],
  })
  if (!selected) return
  importing.value = true
  try {
    const server = await store.importServer(selected as string)
    toast.success(t('mcp.list.toast.imported'))
    void select(server.id)
  } catch (e) {
    toast.error(String(e))
  } finally {
    importing.value = false
  }
}

async function handleExport(server: McpServer) {
  const destPath = await save({
    defaultPath: `${server.name}.json`,
    filters: [{ name: 'JSON', extensions: ['json'] }],
  })
  if (!destPath) return
  try {
    await store.exportServer(server.id, destPath)
    toast.success(t('mcp.list.toast.exported'))
  } catch (e) {
    toast.error(String(e))
  }
}

async function handleDelete(server: McpServer) {
  if (!(await confirm({
    title: t('mcp.list.confirmDelete.title'),
    message: t('mcp.list.confirmDelete.message', { name: server.name }),
    confirmLabel: t('common.delete'),
  }))) return
  deletingId.value = server.id
  try {
    await store.deleteServer(server.id)
    // The delete confirm covers any unsaved edits of the open server.
    if (selectedId.value === server.id) setSelection(null)
    toast.success(t('mcp.list.toast.deleted'))
  } catch (e) {
    toast.error(String(e))
  } finally {
    deletingId.value = null
  }
}

// Toggling `enabled` re-uses update. Secret rows are sent as key-only entries
// (value omitted) so the backend keeps the stored VALUEs untouched.
async function handleToggleEnabled(server: McpServer) {
  togglingId.value = server.id
  try {
    await store.updateServer({
      id: server.id,
      name: server.name,
      description: server.description,
      transport: server.transport,
      command: server.command,
      args: server.args,
      url: server.url,
      env: server.env_keys.map(key => ({ key })),
      headers: server.header_keys.map(key => ({ key })),
      enabled: !server.enabled,
    })
    toast.success(server.enabled ? t('mcp.list.toast.disabled') : t('mcp.list.toast.enabled'))
  } catch (e) {
    toast.error(String(e))
  } finally {
    togglingId.value = null
  }
}

function handleDuplicate(server: McpServer) {
  const seed = duplicateForm(formFromServer(server), copyName(server.name, store.items.map((s) => s.name)))
  void startNew(seed).then((opened) => {
    if (opened && (server.env_keys.length || server.header_keys.length)) toast.info(t('mcp.detail.duplicated'))
  })
}

function openSettings(row: McpRow) {
  const section = builtins.value.find((b) => b.name === row.name)?.section
  if (section) router.push({ path: '/settings', query: { section } })
}

async function handleToggleBuiltin(b: Builtin) {
  togglingId.value = BUILTIN_PREFIX + b.name
  try {
    await store.setBuiltinEnabled(b.name, !b.enabled)
    await appSettings.refresh()
    toast.success(b.enabled ? t('mcp.list.toast.disabled') : t('mcp.list.toast.enabled'))
  } catch (e) {
    toast.error(String(e))
  } finally {
    togglingId.value = null
  }
}

function onSaved(id: string) {
  if (id !== selectedId.value) setSelection(id)
}

</script>

<template>
  <div class="relative flex h-full min-h-0">
    <ListDetailSidebar
      v-model:search="search"
      v-model:filters="filters"
      :title="t('nav.mcp')"
      :new-item-label="t('mcp.editor.newTitle')"
      :groups="groups"
      :selected-id="isNew ? null : selectedId"
      collapse-key="mcp.collapsed"
      :filter-defs="filterDefs"
      :sorts="sorts"
      default-sort="name"
      default-grouped
      :grouped-label="t('listPane.groupByType')"
      :search-placeholder="t('mcp.list.searchPlaceholder')"
      :loading="store.loading"
      :error="store.error"
      :flat-when-single="false"
      :busy="importing ? t('mcp.list.importing') : null"
      row-actions-visible
      @select="select"
      @add="startNew()"
      @reload="refresh"
    >
      <template #create>
        <DropdownItem :disabled="importing" @click="handleImport">
          <Upload class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ importing ? t('mcp.list.importing') : t('mcp.list.import') }}
        </DropdownItem>
      </template>

      <template #group-below-header="{ group }">
        <!-- Without folders the one list starts with it. -->
        <ConnectorGroupBar
          v-if="showConnectors && (group.key === GROUP_CONNECTOR || group.key === FLAT_GROUP)"
          :connectors="connectorStore.list?.connectors ?? null"
          :refreshing="connectorStore.refreshing"
          :error="selectedConnector ? null : connectorStore.error"
          :set-all-error="setAllError"
          @set-all="handleSetAll"
          @refresh="connectorStore.refresh()"
        />
      </template>

      <template #group-footer="{ group }">
        <UnconnectedConnectors
          v-if="showConnectors && (group.key === GROUP_CONNECTOR || group.key === FLAT_GROUP)"
          :rows="unconnectedRows"
          :selected-id="isNew ? null : selectedId"
          :force-open="!!search.trim()"
          @select="select"
        />
      </template>

      <template #row="{ row }">
        <McpRowContent :row="row" :default-is-codex="defaultIsCodex" />
      </template>

      <template #row-actions="{ row }">
        <ToggleSwitch
          v-if="rowSwitch(row)"
          :checked="rowSwitch(row)!.on"
          :loading="togglingId === row.id"
          :disabled="togglingId === row.id"
          :label="`${rowSwitch(row)!.on ? t('mcp.list.disable') : t('mcp.list.enable')} ${row.name}`"
          @toggle="rowSwitch(row)!.toggle()"
        />
      </template>
    </ListDetailSidebar>

    <McpServerDetail
      v-if="isNew"
      :key="`new-${draftKey}`"
      ref="detailRef"
      :server="null"
      :seed="draftSeed"
      :default-is-codex="defaultIsCodex"
      :toggling="false"
      @saved="onSaved"
    />
    <McpServerDetail
      v-else-if="selectedServer"
      :key="selectedServer.id"
      ref="detailRef"
      :server="selectedServer"
      :default-is-codex="defaultIsCodex"
      :toggling="togglingId === selectedServer.id"
      @saved="onSaved"
      @toggle-enabled="handleToggleEnabled(selectedServer)"
      @export="handleExport(selectedServer)"
      @duplicate="handleDuplicate(selectedServer)"
      @delete="handleDelete(selectedServer)"
    />
    <ClaudeConnectorDetail
      v-else-if="selectedRow && selectedRow.kind === 'connector'"
      :key="selectedRow.id"
      :connector="selectedConnector"
      :loading="connectorStore.loading"
      :error="selectedConnector && accessErrors[selectedConnector.id]"
      :refresh-error="connectorStore.error"
      :refreshing="connectorStore.refreshing"
      :strict="connectorStore.list?.strict ?? true"
      @set-access="handleConnectorAccess"
      @refresh="connectorStore.refresh()"
    />
    <McpInfoDetail
      v-else-if="selectedRow && selectedRow.kind === 'builtin'"
      :key="selectedRow.id"
      :row="selectedRow"
      :status-label="selectedBuiltin?.status ?? ''"
      :enabled="selectedBuiltin?.enabled"
      :toggling="togglingId === selectedRow.id"
      :configurable="!!selectedBuiltin?.section"
      :tool-groups="selectedBuiltin?.toolGroups"
      @settings="openSettings(selectedRow)"
      @toggle="selectedBuiltin && handleToggleBuiltin(selectedBuiltin)"
    />
    <DetailEmpty
      v-else
      :icon="Server"
      :text="store.items.length === 0 && !store.loading ? t('mcp.list.empty.title') : t('mcp.list.noSelection')"
    >
      <template v-if="store.items.length === 0 && !store.loading">
        <p class="mx-auto mt-1 max-w-60 text-meta text-subtle-foreground">{{ t('mcp.list.empty.hint') }}</p>
        <Button class="mt-4" @click="startNew()">
          <Plus class="h-3.5 w-3.5" :stroke-width="2" />
          {{ t('common.new') }}
        </Button>
      </template>
    </DetailEmpty>
  </div>
</template>
