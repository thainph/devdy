<script setup lang="ts">
// The web layout's MCP servers screen: the desktop's McpServersView over the
// Host's `mcp_servers` list (host feature `mcp_admin`, ../sources/mcp). Same
// sidebar ("My MCP": built-ins then servers, each with an on/off switch), the
// shared detail panes (McpServerDetailView / McpInfoDetail) and the same toasts.
//
// What the Host keeps desktop-only is shown but locked, with why: an existing
// server's transport / command / args / URL, a new stdio server (the draft
// offers http / sse), Import / Export (a file
// with secrets), Duplicate of a stdio server and Google sign-in. Secret values
// are write-only: a key shows "stored" only when the Host has a value for it.
// Test connection runs on the Host against the saved target (a draft is saved
// first). The web turns a server ON only when it is http / sse to a public
// https:// URL (the Host's rule, ../../mcpEnablePolicy); anything may be turned
// off. A server created here is saved off.
//
// The selected row is the pane's `id` param (never anything secret); a draft
// lives in memory only.
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Plus, Server, Upload } from 'lucide-vue-next'
import { Button, DropdownItem, ToggleSwitch } from '@/components/ui'
import { provideListPane } from '@/composables/useListPane'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'
import ListDetailSidebar from '@/components/listDetail/ListDetailSidebar.vue'
import DetailEmpty from '@/components/listDetail/DetailEmpty.vue'
import McpServerDetailView from '@/components/mcp/McpServerDetailView.vue'
import McpInfoDetail from '@/components/mcp/McpInfoDetail.vue'
import McpRowContent from '@/components/mcp/McpRowContent.vue'
import type { ListSort } from '@/lib/listGroups'
import type { ListFilterDef, ListFilterValues } from '@/lib/listSidebarView'
import {
  BUILTIN_PREFIX,
  DEVDY_TOOL_GROUPS,
  MCP_TYPES,
  builtinRow,
  builtinState,
  builtinTone,
  compareMcpRows,
  copyName,
  duplicateForm,
  formFromServer,
  groupMcpRows,
  matchesMcpRow,
  mcpRowType,
  serverRow,
  type BuiltinInfo,
  type McpForm,
  type McpRow,
} from '@/lib/mcpRows'
import { keyHasValue, serverFromWire, webCanDuplicate } from '@/lib/remoteDesktop/mcp'
import { useControllerSession } from '../../session'
import type { PaneEmits, PaneProps } from '../panes'
import { createMcpSource } from '../sources/mcp'
import { webMayEnableServer } from '../../mcpEnablePolicy'

const props = defineProps<PaneProps>()
const emit = defineEmits<PaneEmits>()

const { t } = useI18n()
const { confirm } = useConfirm()
const { toast } = useToast()
const session = useControllerSession()
const source = createMcpSource(session)
// The list column hides per screen (⌘B), as on the desktop.
provideListPane('mcp', { autoHide: true })

const desktopOnly = computed(() => t('remoteDesktop.projects.errors.desktop_only'))

const deletingId = ref<string | null>(null)
const togglingId = ref<string | null>(null)

const servers = computed(() => source.state.info?.servers ?? [])
const fullServers = computed(() => servers.value.map(serverFromWire))

// ── Built-in native servers ─────────────────────────────────────────────────

interface Builtin extends BuiltinInfo {
  description: string
  status: string
  enabled: boolean
  toolGroups?: string[]
}

const builtins = computed<Builtin[]>(() => {
  const info = source.state.info
  if (!info) return []
  const google = { hasClient: info.google_has_client, accounts: info.google_accounts }
  return info.builtins.flatMap((b): Builtin[] => {
    if (b.name !== 'devdy' && b.name !== 'google') return []
    const state = builtinState(b.name, b.enabled, google)
    const tools = `mcp__${b.name}__*`
    return [
      {
        name: b.name,
        tools,
        tone: builtinTone(state),
        status: t(`mcp.list.builtin.${state}`),
        description:
          b.name === 'devdy'
            ? t('mcp.list.builtin.description', { tools })
            : t('mcp.list.builtin.googleDescription', { tools }),
        enabled: b.enabled,
        toolGroups: b.name === 'devdy' ? DEVDY_TOOL_GROUPS : undefined,
      },
    ]
  })
})

// ── Sidebar rows ────────────────────────────────────────────────────────────

const search = ref('')
const filters = ref<ListFilterValues>({ type: '' })

function typeLabel(type: string): string {
  return t(`mcp.list.groups.${type}`)
}

const allRows = computed<McpRow[]>(() => [
  ...builtins.value.map((b) => builtinRow(b, b.description)),
  ...fullServers.value.map(serverRow),
])

const filterDefs = computed<ListFilterDef[]>(() => {
  const counts = new Map<string, number>()
  for (const r of allRows.value) counts.set(mcpRowType(r), (counts.get(mcpRowType(r)) ?? 0) + 1)
  return [
    {
      key: 'type',
      title: t('listPane.filterType'),
      options: MCP_TYPES.map((type) => ({ value: type, label: typeLabel(type), count: counts.get(type) ?? 0 })),
    },
  ]
})

const groups = computed(() =>
  groupMcpRows(
    allRows.value.filter((r) => (!filters.value.type || mcpRowType(r) === filters.value.type) && matchesMcpRow(r, search.value)),
    { mine: t('mcp.list.groups.mine') },
  ),
)

const sorts = computed<ListSort<McpRow>[]>(() => [{ value: 'name', label: t('common.sortByName'), compare: compareMcpRows }])

/** An off server the web may not turn on (the Host would refuse `desktop_only`). */
function enableLocked(id: string): boolean {
  const s = servers.value.find((x) => x.id === id)
  return !!s && !s.enabled && !webMayEnableServer(s)
}
const enableDesktopOnly = computed(() => t('remoteDesktop.mcp.enableDesktopOnly'))

/** The row's on/off switch (built-ins and the user's servers). */
function rowSwitch(row: McpRow): { on: boolean; toggle: () => void; locked?: boolean } | null {
  if (row.kind === 'server') {
    return { on: row.enabled, toggle: () => void handleToggleEnabled(row.id, row.enabled), locked: enableLocked(row.id) }
  }
  const b = row.kind === 'builtin' ? builtins.value.find((x) => x.name === row.name) : undefined
  return b ? { on: b.enabled, toggle: () => void handleToggleBuiltin(b) } : null
}

const defaultIsCodex = computed(() => source.state.info?.default_engine === 'codex')

// ── Selection (the pane's `id` param) ───────────────────────────────────────

const selectedId = computed(() => {
  const s = props.surface
  return s.kind === 'page' && typeof s.params?.id === 'string' ? s.params.id : null
})
const isNew = ref(false)
const draftKey = ref(0)
const draftSeed = ref<McpForm | null>(null)
const detailRef = ref<InstanceType<typeof McpServerDetailView> | null>(null)

function setSelection(id: string | null) {
  isNew.value = false
  draftSeed.value = null
  emit('set-params', id ? { id } : {})
}

const selectedWire = computed(() => servers.value.find((s) => s.id === selectedId.value) ?? null)
const selectedServer = computed(() => (selectedWire.value ? serverFromWire(selectedWire.value) : null))
const selectedRow = computed(() => allRows.value.find((r) => r.id === selectedId.value) ?? null)
const selectedBuiltin = computed(() =>
  selectedRow.value?.kind === 'builtin' ? (builtins.value.find((b) => b.name === selectedRow.value?.name) ?? null) : null,
)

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

async function startNew(seed: McpForm | null = null): Promise<boolean> {
  if (!(await confirmDiscard())) return false
  draftKey.value++
  emit('set-params', {})
  isNew.value = true
  draftSeed.value = seed
  return true
}

// The selected row vanished (deleted elsewhere): clear the selection once the
// list has settled.
watch(
  () => [source.state.info, allRows.value] as const,
  ([info]) => {
    if (info && selectedId.value && !selectedRow.value) setSelection(null)
  },
)

// ── Data ────────────────────────────────────────────────────────────────────

onMounted(() => source.load())
watch(source.available, (ok) => ok && source.load())
onBeforeUnmount(() => source.dispose())

// ── Actions ─────────────────────────────────────────────────────────────────

async function handleDelete(id: string, name: string) {
  if (
    !(await confirm({
      title: t('mcp.list.confirmDelete.title'),
      message: t('mcp.list.confirmDelete.message', { name }),
      confirmLabel: t('common.delete'),
    }))
  )
    return
  deletingId.value = id
  const r = await source.remove(id)
  deletingId.value = null
  if (!r.ok) return toast.error(r.error ?? '')
  if (selectedId.value === id) setSelection(null)
  toast.success(t('mcp.list.toast.deleted'))
}

async function handleToggleEnabled(id: string, enabled: boolean) {
  // Turning on a server the Host keeps desktop-only: say so, send nothing.
  if (!enabled && enableLocked(id)) return toast.info(enableDesktopOnly.value)
  togglingId.value = id
  const r = await source.setEnabled(id, !enabled)
  togglingId.value = null
  if (!r.ok) return toast.error(r.error ?? '')
  toast.success(enabled ? t('mcp.list.toast.disabled') : t('mcp.list.toast.enabled'))
}

async function handleToggleBuiltin(b: Builtin) {
  togglingId.value = BUILTIN_PREFIX + b.name
  const r = await source.setBuiltinEnabled(b.name, !b.enabled)
  togglingId.value = null
  if (!r.ok) return toast.error(r.error ?? '')
  toast.success(b.enabled ? t('mcp.list.toast.disabled') : t('mcp.list.toast.enabled'))
}

function handleDuplicate() {
  const wire = selectedWire.value
  const server = selectedServer.value
  if (!wire || !server || !webCanDuplicate(wire)) return
  const seed = duplicateForm(formFromServer(server), copyName(server.name, servers.value.map((s) => s.name)))
  void startNew(seed).then((opened) => {
    if (opened && server.header_keys.length) toast.info(t('mcp.detail.duplicated'))
  })
}

function onSaved(id: string) {
  // The Host saves a server created from the web turned off.
  if (isNew.value) toast.info(t('remoteDesktop.mcp.createdOff'))
  if (id !== selectedId.value || isNew.value) setSelection(id)
}

const targetLockedReason = computed(() => {
  const why = t('remoteDesktop.mcp.targetLocked')
  return selectedWire.value?.masked ? `${why} ${t('remoteDesktop.mcp.maskedNote')}` : why
})
const lockedActions = computed(() => ({
  export: desktopOnly.value,
  ...(selectedWire.value && !webCanDuplicate(selectedWire.value) ? { duplicate: desktopOnly.value } : {}),
}))
</script>

<template>
  <div class="relative flex h-full min-h-0" data-pane-key="mcp">
    <DetailEmpty v-if="!source.available.value" :icon="Server" :text="t('remoteDesktop.mcp.unavailable')" />
    <template v-else>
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
        :loading="source.state.loading"
        :error="source.state.loadFailed ? t('controller.data.loadFailed') : null"
        :flat-when-single="false"
        row-actions-visible
        @select="select"
        @add="startNew()"
        @reload="source.load()"
      >
        <template #create>
          <DropdownItem disabled :title="desktopOnly">
            <Upload class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('mcp.list.import') }}
          </DropdownItem>
        </template>

        <template #row="{ row }">
          <McpRowContent :row="row" :default-is-codex="defaultIsCodex" />
        </template>

        <template #row-actions="{ row }">
          <ToggleSwitch
            v-if="rowSwitch(row)"
            :checked="rowSwitch(row)!.on"
            :loading="togglingId === row.id"
            :disabled="togglingId === row.id || !!rowSwitch(row)!.locked"
            :label="rowSwitch(row)!.locked ? `${row.name}: ${enableDesktopOnly}` : `${rowSwitch(row)!.on ? t('mcp.list.disable') : t('mcp.list.enable')} ${row.name}`"
            @toggle="rowSwitch(row)!.toggle()"
          />
        </template>
      </ListDetailSidebar>

      <McpServerDetailView
        v-if="isNew"
        :key="`new-${draftKey}`"
        ref="detailRef"
        :server="null"
        :seed="draftSeed"
        :default-is-codex="defaultIsCodex"
        :toggling="false"
        :create="source.create"
        :update="source.update"
        :test="source.test"
        :draft-transports="['http', 'sse']"
        :draft-transport-hint="t('remoteDesktop.mcp.stdioOnDesktop')"
        :draft-test-locked-reason="t('remoteDesktop.mcp.saveBeforeTest')"
        @saved="onSaved"
      />
      <McpServerDetailView
        v-else-if="selectedServer && selectedWire"
        :key="selectedServer.id"
        ref="detailRef"
        :server="selectedServer"
        :default-is-codex="defaultIsCodex"
        :toggling="togglingId === selectedServer.id"
        :create="source.create"
        :update="source.update"
        :test="source.test"
        :target-locked-reason="targetLockedReason"
        :has-value="(key: string) => keyHasValue(selectedWire!, key)"
        :locked-actions="lockedActions"
        @saved="onSaved"
        @toggle-enabled="handleToggleEnabled(selectedServer.id, selectedServer.enabled)"
        @duplicate="handleDuplicate"
        @delete="handleDelete(selectedServer.id, selectedServer.name)"
      />
      <McpInfoDetail
        v-else-if="selectedRow && selectedRow.kind === 'builtin'"
        :key="selectedRow.id"
        :row="selectedRow"
        :status-label="selectedBuiltin?.status ?? ''"
        :enabled="selectedBuiltin?.enabled"
        :toggling="togglingId === selectedRow.id"
        :configurable="false"
        :tool-groups="selectedBuiltin?.toolGroups"
        @toggle="selectedBuiltin && handleToggleBuiltin(selectedBuiltin)"
      />
      <DetailEmpty
        v-else
        :icon="Server"
        :text="servers.length === 0 && source.state.info ? t('mcp.list.empty.title') : t('mcp.list.noSelection')"
      >
        <template v-if="servers.length === 0 && source.state.info">
          <p class="mx-auto mt-1 max-w-60 text-meta text-subtle-foreground">{{ t('mcp.list.empty.hint') }}</p>
          <Button class="mt-4" @click="startNew()">
            <Plus class="h-3.5 w-3.5" :stroke-width="2" />
            {{ t('common.new') }}
          </Button>
        </template>
      </DetailEmpty>
    </template>
  </div>
</template>
