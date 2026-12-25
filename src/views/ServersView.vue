<script setup lang="ts">
// Servers screen, laid out like the Notes window: the sidebar lists the VPS
// servers (search; tag filter, sort and folders by first tag in the search
// menu; status chips under the search box; Test all in the header; each row's
// status dot and last check, with Test / Copy SSH on hover) and the right pane
// edits the selected one inline (ServerDetail). The selection lives
// in the URL query — `?id=<id>` a server, `?new=1` a blank draft — so a
// reload reopens it.
import { computed, onMounted, reactive, ref, watch } from 'vue'
import { byNewest, byText, splitTags, type ListSort } from '@/lib/listGroups'
import type { ListFilterDef, ListFilterValues } from '@/lib/listSidebarView'
import { useI18n } from 'vue-i18n'
import { useRoute, useRouter } from 'vue-router'
import { Activity, Copy, HardDrive, Loader2, Plug } from 'lucide-vue-next'
import { Button } from '@/components/ui'
import { provideListPane } from '@/composables/useListPane'
import ListDetailSidebar from '@/components/listDetail/ListDetailSidebar.vue'
import DetailEmpty from '@/components/listDetail/DetailEmpty.vue'
import ServerDetail, { type ServerPrefill } from '@/components/servers/ServerDetail.vue'
import { useActivatedRefresh } from '@/composables/useActivatedRefresh'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'
import { relativeAge } from '@/lib/itemText'
import {
  allServerTags,
  countStatuses,
  filterServers,
  groupServers,
  serverStatus,
  serverTarget,
  sshCommand,
  summarizeTests,
  type ServerStatus,
} from '@/lib/serverRows'
import { useServersStore, type TestConnectionResult, type VpsServer } from '@/stores/servers'

// Named explicitly: <KeepAlive :include> in App.vue matches on component name,
// and an inferred name is a build detail that minification can change.
defineOptions({ name: 'ServersView' })

const route = useRoute()
const router = useRouter()
const store = useServersStore()
const { confirm } = useConfirm()
const { toast } = useToast()
// The list column hides per screen (⌘B) and with Focus (⌘.).
provideListPane('servers', { autoHide: true })
const { t } = useI18n()

// ── Sidebar ─────────────────────────────────────────────────────────────────

const search = ref('')
/** `tag`: '' = every tag. */
const filters = ref<ListFilterValues>({ tag: '' })

// The filtered tag left with its last server drops out of the options, and the
// sidebar shows everything again.
const filterDefs = computed<ListFilterDef[]>(() => {
  const tags = allServerTags(store.items)
  if (tags.length === 0) return []
  const counts = new Map<string, number>()
  for (const s of store.items) for (const tag of splitTags(s.tags)) counts.set(tag, (counts.get(tag) ?? 0) + 1)
  return [{
    key: 'tag',
    title: t('listPane.filterTag'),
    options: tags.map((tag) => ({ value: tag, label: tag, count: counts.get(tag) ?? 0 })),
  }]
})

/** The status chip pressed under the search box: '' = every status. Kept out of
 * `filters` (no menu section), so it survives the menu's prune and reset. */
const statusFilter = ref<ServerStatus | ''>('')

/** Search + tag only: the chips count what the list would show for each status. */
const searched = computed(() =>
  filterServers(store.items, { search: search.value, tag: filters.value.tag ?? '' }),
)

const statusCounts = computed(() => countStatuses(searched.value))

// A chip with nothing to count is hidden, unless it is the one pressed (so it
// can still be released).
const statusChips = computed(() =>
  (['online', 'offline', 'unknown'] as const)
    .map((status) => ({ status, count: statusCounts.value[status] }))
    .filter((c) => c.count > 0 || c.status === statusFilter.value),
)

function toggleStatus(status: ServerStatus) {
  statusFilter.value = statusFilter.value === status ? '' : status
}

const groups = computed(() =>
  groupServers(
    statusFilter.value ? searched.value.filter((s) => serverStatus(s) === statusFilter.value) : searched.value,
    t('servers.list.untagged'),
  ),
)

const sorts = computed<ListSort<VpsServer>[]>(() => [
  { value: 'name', label: t('common.sortByName'), compare: byText((s) => s.label) },
  { value: 'added', label: t('common.sortByAdded'), compare: byNewest((s) => s.created_at) },
])

// ── Selection (URL query) ───────────────────────────────────────────────────

type Selection = { kind: 'none' } | { kind: 'server'; id: string } | { kind: 'new' }

const selection = ref<Selection>({ kind: 'none' })
/** Bumped per blank draft so ServerDetail remounts with a fresh form. */
const draftSeq = ref(0)
const draftPrefill = ref<ServerPrefill | null>(null)
const detailRef = ref<InstanceType<typeof ServerDetail> | null>(null)

function selectionQuery(sel: Selection): Record<string, string> {
  if (sel.kind === 'server') return { id: sel.id }
  if (sel.kind === 'new') return { new: '1' }
  return {}
}

function sameSelection(a: Selection, b: Selection): boolean {
  return a.kind === b.kind && (a.kind !== 'server' || a.id === (b as { id: string }).id)
}

// In-screen moves (already confirmed) set the selection first, then the URL,
// so the query watcher sees nothing new and only outside changes reach it.
function navigate(sel: Selection) {
  selection.value = sel
  void router.replace({ query: selectionQuery(sel) })
}

// Only this route's query: a kept-alive screen still sees other routes'.
watch(
  () => (route.name === 'servers' ? route.query : null),
  async (query, before) => {
    if (!query) return
    // Back from another screen via a bare /servers link: keep what was open
    // (and any unsaved draft) rather than dropping it.
    if (before === null && Object.keys(query).length === 0 && selection.value.kind !== 'none') {
      void router.replace({ query: selectionQuery(selection.value) })
      return
    }
    const id = typeof query.id === 'string' ? query.id : ''
    const next: Selection = id ? { kind: 'server', id } : query.new === '1' ? { kind: 'new' } : { kind: 'none' }
    if (sameSelection(next, selection.value)) return
    // An outside ?id= / ?new=1 (e.g. a redirect) must not drop a dirty draft silently.
    if (!(await confirmDiscard())) {
      void router.replace({ query: selectionQuery(selection.value) })
      return
    }
    if (next.kind === 'new') {
      draftPrefill.value = null
      draftSeq.value++
    }
    selection.value = next
  },
  { immediate: true },
)

const selectedId = computed(() => (selection.value.kind === 'server' ? selection.value.id : null))
const selectedServer = computed(() =>
  selectedId.value ? store.items.find((s) => s.id === selectedId.value) ?? null : null,
)
const detailKey = computed(() =>
  selection.value.kind === 'server' ? selection.value.id : `new-${draftSeq.value}`,
)

/** Leaving unsaved edits takes a confirm; true = go ahead. */
async function confirmDiscard(): Promise<boolean> {
  if (!detailRef.value?.dirty) return true
  return confirm({
    title: t('servers.detail.discardTitle'),
    message: t('servers.detail.discardMessage'),
    confirmLabel: t('servers.detail.discard'),
  })
}

async function select(id: string) {
  if (id === selectedId.value) return
  if (!(await confirmDiscard())) return
  navigate({ kind: 'server', id })
}

async function openDraft(prefill: ServerPrefill | null) {
  if (!(await confirmDiscard())) return
  draftPrefill.value = prefill
  draftSeq.value++
  navigate({ kind: 'new' })
}

function duplicate() {
  const s = selectedServer.value
  if (!s) return
  // No key file / passphrase: those are per-server secrets.
  void openDraft({
    label: t('servers.detail.copyLabel', { label: s.label }),
    host: s.host,
    port: s.port,
    username: s.username,
    auth_method: s.auth_method,
    tags: s.tags,
  })
}

function onSaved(server: VpsServer, created: boolean) {
  if (created) navigate({ kind: 'server', id: server.id })
}

// ── Load ────────────────────────────────────────────────────────────────────

const loaded = ref(false)

async function refresh() {
  await store.fetchServers()
  loaded.value = true
}

onMounted(() => {
  void refresh()
})

// Cached by <KeepAlive> (App.vue): onMounted fires once for the app's whole
// lifetime, so re-show the screen with fresh data instead of whatever it read
// the very first time.
useActivatedRefresh(() => refresh())

// A stale ?id= (deleted here or elsewhere) clears the selection.
watch([selectedId, selectedServer, loaded], () => {
  if (route.name !== 'servers' || !loaded.value || store.loading || store.error) return
  if (selectedId.value && !selectedServer.value) navigate({ kind: 'none' })
})

// ── Tests ───────────────────────────────────────────────────────────────────

/** Last result per server id, while the screen lives. */
const testResults = reactive(new Map<string, TestConnectionResult>())
const testingIds = reactive(new Set<string>())
const testingAll = ref(false)

async function runTest(id: string): Promise<TestConnectionResult> {
  testingIds.add(id)
  try {
    const result = await store.testConnection(id)
    testResults.set(id, result)
    return result
  } catch (e) {
    const result = { ok: false, message: String(e) }
    testResults.set(id, result)
    throw e
  } finally {
    testingIds.delete(id)
  }
}

/** A row's hover Test: the dot shows the outcome; a toast names it too, since
 * the server may not be the one open in the detail pane. */
async function testRow(server: VpsServer) {
  if (testingIds.has(server.id)) return
  try {
    const result = await runTest(server.id)
    const status = t(`servers.list.status.${result.ok ? 'online' : 'offline'}`)
    const message = t('servers.list.toast.testResult', { label: server.label, status })
    if (result.ok) toast.success(message)
    else toast.error(message)
  } catch (e) {
    toast.error(String(e))
  }
}

async function copySsh(server: VpsServer) {
  try {
    await navigator.clipboard.writeText(sshCommand(server))
    toast.success(t('servers.detail.sshCopied'))
  } catch (e) {
    toast.error(String(e))
  }
}

/** A row's right-hand note: when it was last checked. */
function checkedLabel(server: VpsServer): string {
  if (testingIds.has(server.id)) return t('servers.editor.testing')
  return server.last_checked_at ? relativeAge(server.last_checked_at) : t('servers.list.status.notChecked')
}

const DOT_CLASS: Record<ServerStatus, string> = {
  online: 'bg-success',
  offline: 'bg-destructive',
  unknown: 'border-[1.5px] border-subtle-foreground',
}

async function testSelected() {
  if (!selectedId.value) return
  // The detail pane shows the outcome inline.
  await runTest(selectedId.value).catch(() => {})
}

async function testAll() {
  if (testingAll.value || store.items.length === 0) return
  testingAll.value = true
  try {
    const results = await Promise.allSettled(store.items.map((s) => runTest(s.id)))
    const { online, offline } = summarizeTests(results)
    const message = t('servers.list.toast.testAllSummary', { online, offline })
    if (offline === 0) toast.success(message)
    else toast.error(message)
  } finally {
    testingAll.value = false
  }
}

// ── Delete ──────────────────────────────────────────────────────────────────

const deletingId = ref<string | null>(null)

async function handleDelete(server: VpsServer) {
  if (!(await confirm({
    title: t('servers.list.confirmDelete.title'),
    message: t('servers.list.confirmDelete.message', { label: server.label }),
    confirmLabel: t('common.delete'),
  }))) return
  deletingId.value = server.id
  try {
    await store.deleteServer(server.id)
    testResults.delete(server.id)
    if (selectedId.value === server.id) navigate({ kind: 'none' })
    toast.success(t('servers.list.toast.deleted'))
  } catch (e) {
    toast.error(String(e))
  } finally {
    deletingId.value = null
  }
}
</script>

<template>
  <div class="relative flex h-full min-h-0">
    <ListDetailSidebar
      v-model:search="search"
      v-model:filters="filters"
      :title="t('nav.servers')"
      :new-item-label="t('servers.detail.newTitle')"
      :groups="groups"
      :selected-id="selectedId"
      collapse-key="devdy.servers.collapsedGroups"
      :filter-defs="filterDefs"
      :sorts="sorts"
      default-sort="name"
      :grouped-label="t('listPane.groupByTag')"
      :search-placeholder="t('servers.list.searchPlaceholder')"
      :loading="store.loading && !loaded"
      :error="store.error"
      :empty-store="loaded && store.items.length === 0"
      :empty-title="t('servers.list.empty.title')"
      :empty-hint="t('servers.list.empty.hint')"
      row-actions-overlay
      @select="select"
      @add="openDraft(null)"
      @reload="refresh"
    >
      <!-- Test all, in plain sight; its spinner doubles as the busy indicator. -->
      <template #header-actions>
        <Button
          variant="outline"
          size="xs"
          class="shrink-0"
          :disabled="testingAll || store.items.length === 0"
          :title="t('servers.list.testAll')"
          @click="testAll"
        >
          <Loader2 v-if="testingAll" class="h-3 w-3 animate-spin" :stroke-width="2" />
          <Activity v-else class="h-3 w-3" :stroke-width="1.75" />
          {{ t('servers.list.testAllShort') }}
        </Button>
      </template>
      <template v-if="statusChips.length > 0" #below-search>
        <div class="flex flex-wrap gap-1.5" role="group" :aria-label="t('servers.list.statusFilter')">
          <button
            v-for="c in statusChips"
            :key="c.status"
            type="button"
            class="flex cursor-pointer items-center gap-1.5 rounded-full border px-2 py-0.5 text-2xs tabular-nums transition-colors"
            :class="statusFilter === c.status
              ? 'border-transparent bg-primary/10 text-foreground'
              : 'border-border/60 text-muted-foreground hover:bg-accent/50 hover:text-foreground'"
            :aria-pressed="statusFilter === c.status"
            @click="toggleStatus(c.status)"
          >
            <span class="h-2 w-2 shrink-0 rounded-full" :class="DOT_CLASS[c.status]" aria-hidden="true" />
            {{ t(`servers.list.summary.${c.status}`, { n: c.count }) }}
          </button>
        </div>
      </template>
      <template #row="{ row }">
        <span class="flex w-full min-w-0 items-center gap-1.5">
          <Loader2
            v-if="testingIds.has(row.id)"
            class="h-2.5 w-2.5 shrink-0 animate-spin text-primary"
            :stroke-width="2.5"
            aria-hidden="true"
          />
          <span v-else class="h-2 w-2 shrink-0 rounded-full" :class="DOT_CLASS[serverStatus(row)]" aria-hidden="true" />
          <span class="sr-only">
            {{ testingIds.has(row.id)
              ? t('servers.editor.testing')
              : t(`servers.list.status.${serverStatus(row) === 'unknown' ? 'notChecked' : serverStatus(row)}`) }}
          </span>
          <span class="min-w-0 flex-1 truncate text-sm font-medium leading-snug">{{ row.label }}</span>
          <span
            class="shrink-0 text-2xs"
            :class="serverStatus(row) === 'offline' && !testingIds.has(row.id) ? 'text-destructive' : 'text-subtle-foreground'"
          >
            {{ checkedLabel(row) }}
          </span>
        </span>
        <span class="mt-1 truncate pl-3.5 font-mono text-meta text-subtle-foreground">{{ serverTarget(row) }}</span>
      </template>
      <!-- Outside the row's click area, so they never select it. -->
      <template #row-actions="{ row }">
        <Button
          variant="ghost"
          size="icon-xs"
          :disabled="testingIds.has(row.id)"
          :title="t('servers.list.testTitle')"
          :aria-label="t('servers.list.testTitle')"
          @click="testRow(row)"
        >
          <Plug class="h-3 w-3" :stroke-width="1.75" />
        </Button>
        <Button
          variant="ghost"
          size="icon-xs"
          :title="t('servers.detail.copySsh')"
          :aria-label="t('servers.detail.copySsh')"
          @click="copySsh(row)"
        >
          <Copy class="h-3 w-3" :stroke-width="1.75" />
        </Button>
      </template>
    </ListDetailSidebar>

    <ServerDetail
      v-if="selection.kind === 'new' || selectedServer"
      ref="detailRef"
      :key="detailKey"
      :server="selection.kind === 'new' ? null : selectedServer"
      :prefill="selection.kind === 'new' ? draftPrefill : null"
      :test-result="selectedId ? testResults.get(selectedId) ?? null : null"
      :testing="!!selectedId && testingIds.has(selectedId)"
      :deleting="!!selectedId && deletingId === selectedId"
      @saved="onSaved"
      @test="testSelected"
      @delete="selectedServer && handleDelete(selectedServer)"
      @duplicate="duplicate"
    />
    <DetailEmpty v-else :icon="HardDrive" :text="t('servers.list.noSelection')" />
  </div>
</template>
