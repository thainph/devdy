<script setup lang="ts">
/**
 * The desktop layout's Rules screen (host feature `skills_rules`): the
 * desktop's RulesView over the Host's library actions — the same sidebar,
 * detail pane (components/rules/RuleDetail) and group manager, fed through
 * ../sources/library. The selection lives in the pane's params (`?id=` /
 * `?new=1`), as the desktop keeps it in its URL. Import picks a .md in the
 * browser and Export downloads one; the rules folder (Open folder) stays on
 * the desktop.
 */
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Layers, RefreshCw, ScrollText, Upload } from 'lucide-vue-next'
import { byNewest, byText, type ListSort } from '@/lib/listGroups'
import type { ListFilterDef, ListFilterValues } from '@/lib/listSidebarView'
import { savedWithoutFolderNames } from '@/lib/savedWithoutFolder'
import { UNGROUPED, buildRuleGroups } from '@/lib/rulesRows'
import { MAX_LIBRARY_FILE_BYTES } from '@/lib/remoteDesktop/library'
import type { Rule } from '@/stores/rules'
import type { Group } from '@/stores/groups'
import { Badge, DropdownItem } from '@/components/ui'
import GroupManagerModal from '@/components/GroupManagerModal.vue'
import ListDetailSidebar from '@/components/listDetail/ListDetailSidebar.vue'
import DetailEmpty from '@/components/listDetail/DetailEmpty.vue'
import RuleDetail from '@/components/rules/RuleDetail.vue'
import { provideListPane } from '@/composables/useListPane'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'
import { useControllerSession } from '../../session'
import { createLibrarySource } from '../sources/library'
import { downloadBase64 } from '../libraryFiles'
import type { PaneEmits, PaneProps } from '../panes'

const props = defineProps<PaneProps>()
const emit = defineEmits<PaneEmits>()

const { t } = useI18n()
provideListPane('rules', { autoHide: true })
const session = useControllerSession()
const source = createLibrarySource(session, 'rule')
onBeforeUnmount(() => source.dispose())
const { confirm } = useConfirm()
const { toast } = useToast()

const state = source.state
const projectCount = computed(() => session.runStore.state.projectList.length)

const deletingId = ref<string | null>(null)
const applyingId = ref<string | null>(null)
/** Item id being re-applied, 'all' for the toolbar action, null when idle. */
const reapplyingId = ref<string | null>(null)
const importing = ref(false)
const groupsOpen = ref(false)

// ── Sidebar ─────────────────────────────────────────────────────────────────

const search = ref('')
/** `group`: '' = all groups, UNGROUPED, or a group id. */
const filters = ref<ListFilterValues>({ group: '' })

/**
 * Rule bodies, so the search reaches the content too (the list only carries
 * name + description). Refetched per rule when its `updated_at` moves. Read
 * from the Host one at a time once a search is typed, not for every listed
 * rule up front, so a large library stays within the browse budget.
 */
const contents = ref<Record<string, string>>({})
const contentStamps = new Map<string, string>()
let loadingContents = false

async function loadContents() {
  if (loadingContents || !search.value.trim()) return
  loadingContents = true
  try {
    for (const r of state.items.filter((r) => contentStamps.get(r.id) !== r.updated_at)) {
      try {
        const rc = await source.ruleSource.getRule(r.id)
        contents.value = { ...contents.value, [r.id]: rc.content }
        contentStamps.set(r.id, r.updated_at)
      } catch {
        /* search falls back to name + description */
      }
    }
  } finally {
    loadingContents = false
  }
}

watch([() => state.items, search], () => void loadContents())

const sidebarGroups = computed(() =>
  buildRuleGroups(state.items, {
    groups: state.groups,
    itemGroups: state.itemGroups,
    contents: contents.value,
    search: search.value,
    groupFilter: filters.value.group ?? '',
    noneLabel: t('groups.ungrouped'),
  }),
)

type RuleListRow = (typeof sidebarGroups.value)[number]['rows'][number]
const sorts = computed<ListSort<RuleListRow>[]>(() => [
  { value: 'name', label: t('common.sortByName'), compare: byText((r) => r.rule.name) },
  { value: 'updated', label: t('common.sortByUpdated'), compare: byNewest((r) => r.rule.updated_at) },
])

// No groups yet: no Group section (a deleted group's filter is dropped).
const filterDefs = computed<ListFilterDef[]>(() =>
  state.groups.length === 0
    ? []
    : [{
        key: 'group',
        title: t('listPane.filterGroup'),
        options: [
          ...state.groups.map((g) => ({ value: g.id, label: g.name, count: g.member_count })),
          { value: UNGROUPED, label: t('groups.ungrouped') },
        ],
      }],
)

const targetLabel = computed<Record<string, string>>(() => ({
  claude: t('rules.editor.targetClaude'),
  codex: t('rules.editor.targetCodex'),
  both: t('rules.editor.targetBoth'),
}))

const groupById = computed(() => new Map(state.groups.map((g) => [g.id, g])))

function groupsOf(ruleId: string): Group[] {
  const ids = state.itemGroups[ruleId] ?? []
  return state.groups.filter((g) => ids.includes(g.id))
}

// ── Selection (pane params) ─────────────────────────────────────────────────

function param(key: string): string | null {
  const v = props.surface.kind === 'page' ? props.surface.params?.[key] : undefined
  return typeof v === 'string' && v ? v : null
}

const selectedId = ref<string | null>(param('id'))
const isNew = ref(!selectedId.value && param('new') === '1')
const detailRef = ref<InstanceType<typeof RuleDetail> | null>(null)
/** Bumped by "+ New" so a second click starts over from a blank draft. */
const draftSeq = ref(0)
/** Remounts the detail per selection, so each one starts from a clean draft. */
const detailKey = computed(() => (isNew.value ? `new-${draftSeq.value}` : selectedId.value ?? ''))
const selectedRule = computed(() => state.items.find((r) => r.id === selectedId.value) ?? null)

function setSelection(id: string | null, draft = false) {
  selectedId.value = id
  isNew.value = draft
  emit('set-params', draft ? { new: '1' } : id ? { id } : {})
}

/** Leaving unsaved edits takes a confirm; true = go ahead. */
async function confirmDiscard(): Promise<boolean> {
  if (!detailRef.value?.dirty) return true
  return confirm({
    title: t('rules.detail.confirmDiscardTitle'),
    message: t('rules.detail.confirmDiscardMessage'),
    confirmLabel: t('rules.detail.confirmDiscard'),
  })
}

// A selection arriving from outside (a restored tab, the palette): unsaved
// edits are confirmed first; a "no" puts the params back.
watch(
  () => [param('id'), param('new')] as const,
  async ([id, draft]) => {
    const next = { id, isNew: !id && draft === '1' }
    if (next.id === selectedId.value && next.isNew === isNew.value) return
    if (!(await confirmDiscard())) {
      setSelection(selectedId.value, isNew.value)
      return
    }
    selectedId.value = next.id
    isNew.value = next.isNew
  },
)

async function select(id: string) {
  if (id === selectedId.value && !isNew.value) return
  if (!(await confirmDiscard())) return
  setSelection(id)
}

async function startNew() {
  if (isNew.value && !detailRef.value?.dirty) return
  if (!(await confirmDiscard())) return
  // A fresh draft even when one is already open (it was confirmed above).
  draftSeq.value++
  setSelection(null, true)
}

async function discardDraft() {
  if (!(await confirmDiscard())) return
  setSelection(null)
}

function onSaved(rule: Rule, created: boolean) {
  if (created) setSelection(rule.id)
}

// The selected rule vanished (deleted elsewhere, or a stale ?id=).
watch(
  () => [state.items, state.loaded] as const,
  () => {
    if (state.loaded && selectedId.value && !state.error && !selectedRule.value) setSelection(null)
  },
)

// ── Data ────────────────────────────────────────────────────────────────────

const authEpoch = computed(() => session.conn.value?.state.authEpoch.value ?? 0)

function refresh() {
  if (source.available.value) source.fetch()
}

watch([authEpoch, source.available], refresh, { immediate: true })

// ── Actions ─────────────────────────────────────────────────────────────────

const failedLines = (failures: { project_name: string; error: string }[]) =>
  failures.map((f) => `• ${f.project_name}: ${f.error}`).join('\n')

async function handleApplyToAll(rule: Rule) {
  const total = projectCount.value
  if (total === 0) {
    toast.error(t('rules.list.toastNoProjects'))
    return
  }
  if (!(await confirm({
    title: t('rules.list.confirmApplyTitle'),
    message: t('rules.list.confirmApplyMessage', { name: rule.name, count: total, project: t(total === 1 ? 'rules.list.project' : 'rules.list.projects') }),
    confirmLabel: t('rules.list.confirmApplyConfirm'),
    variant: 'primary',
  }))) return
  applyingId.value = rule.id
  try {
    const result = await source.applyToAll(rule.id)
    const pending = savedWithoutFolderNames(result.saved_without_folder)
    if (result.failures.length === 0 && result.applied === 0 && pending.length) {
      // Only projects without a folder here: the info toast below says it all.
    } else if (result.failures.length === 0) {
      toast.success(t('rules.list.toastApplied', { name: rule.name, count: result.applied, project: t(result.applied === 1 ? 'rules.list.project' : 'rules.list.projects') }))
    } else {
      toast.error(t('rules.list.toastAppliedPartial', { applied: result.applied, project: t(result.applied === 1 ? 'rules.list.project' : 'rules.list.projects'), failed: result.failures.length, details: failedLines(result.failures) }))
    }
    if (pending.length) toast.info(t('misc.savedWithoutFolder.many', { projects: pending.join(', ') }), 5000)
  } catch (e) {
    toast.error((e as Error).message)
  } finally {
    applyingId.value = null
  }
}

/** Re-write one rule (or all of them) into the projects it is already applied to. */
async function handleReapply(rule?: Rule) {
  if (!(await confirm({
    title: rule ? t('rules.list.confirmReapplyTitle') : t('rules.list.confirmReapplyAllTitle'),
    message: rule ? t('rules.list.confirmReapplyMessage', { name: rule.name }) : t('rules.list.confirmReapplyAllMessage'),
    confirmLabel: t('rules.list.confirmReapplyConfirm'),
    variant: 'primary',
  }))) return
  reapplyingId.value = rule?.id ?? 'all'
  try {
    const result = await source.reapply(rule?.id)
    const pending = savedWithoutFolderNames(result.saved_without_folder)
    if (result.applied === 0 && result.failures.length === 0 && pending.length) {
      // Only projects without a folder here: the info toast below says it all.
    } else if (result.applied === 0 && result.failures.length === 0) {
      toast.info(t('rules.list.toastNothingToReapply'))
    } else if (result.failures.length === 0) {
      toast.success(t('rules.list.toastReapplied', { count: result.applied }))
    } else {
      toast.error(t('rules.list.toastReappliedPartial', { applied: result.applied, failed: result.failures.length, details: failedLines(result.failures) }))
    }
    if (pending.length) toast.info(t('misc.savedWithoutFolder.many', { projects: pending.join(', ') }), 5000)
  } catch (e) {
    toast.error((e as Error).message)
  } finally {
    reapplyingId.value = null
  }
}

async function handleDelete(rule: Rule) {
  if (!(await confirm({
    title: t('rules.list.confirmDeleteTitle'),
    message: t('rules.list.confirmDeleteMessage', { name: rule.name }),
    confirmLabel: t('common.delete'),
  }))) return
  deletingId.value = rule.id
  try {
    // Cleared first so the vanished-selection watcher has nothing to do.
    if (selectedId.value === rule.id) setSelection(null)
    await source.remove(rule.id)
    toast.success(t('rules.list.toastDeleted'))
  } catch (e) {
    toast.error((e as Error).message)
  } finally {
    deletingId.value = null
  }
}

const fileInput = ref<HTMLInputElement | null>(null)

function handleImport() {
  fileInput.value?.click()
}

async function onFilePicked(e: Event) {
  const input = e.target as HTMLInputElement
  const file = input.files?.[0]
  input.value = ''
  if (!file) return
  if (file.size > MAX_LIBRARY_FILE_BYTES) {
    toast.error(t('remoteDesktop.library.errors.too_large'))
    return
  }
  importing.value = true
  try {
    const id = await source.importFile({ name: file.name, text: await file.text() })
    toast.success(t('rules.list.toastImported'))
    if (id && (await confirmDiscard())) setSelection(id)
  } catch (err) {
    toast.error((err as Error).message)
  } finally {
    importing.value = false
  }
}

async function handleExport(rule: Rule) {
  try {
    const file = await source.exportItem(rule.id)
    downloadBase64(file.file_name, file.data_base64, 'text/markdown')
    toast.success(t('rules.list.toastExported'))
  } catch (e) {
    toast.error((e as Error).message)
  }
}
</script>

<template>
  <div v-if="!source.available.value" class="flex h-full" data-testid="rules-pane">
    <DetailEmpty :icon="ScrollText" :text="t('remoteDesktop.library.unavailable')" />
  </div>
  <div v-else class="relative flex h-full min-h-0" data-testid="rules-pane">
    <ListDetailSidebar
      v-model:search="search"
      v-model:filters="filters"
      :title="t('nav.rules')"
      :new-item-label="t('rules.editor.newRule')"
      :groups="sidebarGroups"
      :selected-id="isNew ? null : selectedId"
      collapse-key="devdy.rules.collapsedGroups"
      :filter-defs="filterDefs"
      :sorts="sorts"
      default-sort="name"
      :search-placeholder="t('rules.detail.searchPlaceholder')"
      :loading="state.loading"
      :error="state.error"
      :empty-store="state.loaded && state.items.length === 0"
      :empty-title="t('rules.list.emptyTitle')"
      :empty-hint="t('rules.list.emptyHint')"
      :busy="reapplyingId === 'all' ? t('rules.list.reapplying') : importing ? t('rules.list.importing') : null"
      @select="select"
      @add="startNew"
      @reload="refresh"
    >
      <template #menu>
        <DropdownItem @click="groupsOpen = true">
          <Layers class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('groups.manageRuleGroups') }}
        </DropdownItem>
        <DropdownItem
          :disabled="reapplyingId !== null || state.items.length === 0"
          :title="t('rules.list.reapplyAllHint')"
          @click="handleReapply()"
        >
          <RefreshCw class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ reapplyingId === 'all' ? t('rules.list.reapplying') : t('rules.list.reapplyAll') }}
        </DropdownItem>
      </template>
      <template #create>
        <DropdownItem :disabled="importing" @click="handleImport">
          <Upload class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ importing ? t('rules.list.importing') : t('rules.list.importMd') }}
        </DropdownItem>
      </template>

      <template #row="{ row, selected }">
        <span class="flex min-w-0 items-center gap-1.5">
          <span class="min-w-0 flex-1 truncate font-mono text-sm font-medium leading-snug" :class="selected && 'text-foreground'">
            {{ row.rule.name }}
          </span>
          <Badge v-if="row.rule.target !== 'both'" tone="primary" size="xs" class="shrink-0 uppercase tracking-wide">
            {{ targetLabel[row.rule.target] }}
          </Badge>
        </span>
        <span class="mt-1 truncate text-meta text-subtle-foreground">{{ row.rule.description }}</span>
        <span v-if="row.otherGroupIds.length > 0" class="mt-1.5 flex flex-wrap gap-1">
          <template v-for="gid in row.otherGroupIds" :key="gid">
            <Badge v-if="groupById.get(gid)" :tone="groupById.get(gid)!.color ?? 'neutral'" size="xs">
              {{ groupById.get(gid)!.name }}
            </Badge>
          </template>
        </span>
      </template>
    </ListDetailSidebar>

    <RuleDetail
      v-if="isNew || selectedRule"
      ref="detailRef"
      :key="detailKey"
      :source="source.ruleSource"
      :rule-id="isNew ? null : selectedId"
      :rule="isNew ? null : selectedRule"
      :groups="isNew || !selectedId ? [] : groupsOf(selectedId)"
      :reapplying="!!selectedId && reapplyingId === selectedId"
      :reapply-busy="reapplyingId !== null"
      :applying="!!selectedId && applyingId === selectedId"
      :deleting="!!selectedId && deletingId === selectedId"
      @saved="onSaved"
      @reapply="selectedRule && handleReapply(selectedRule)"
      @apply-all="selectedRule && handleApplyToAll(selectedRule)"
      @export="selectedRule && handleExport(selectedRule)"
      @delete="selectedRule && handleDelete(selectedRule)"
      @discard="discardDraft"
      @missing="setSelection(null)"
    />
    <DetailEmpty v-else :icon="ScrollText" :text="t('rules.detail.noSelection')" />

    <input
      ref="fileInput"
      type="file"
      accept=".md,.markdown"
      :aria-label="t('rules.list.importMd')"
      class="hidden"
      data-testid="rules-import-input"
      @change="onFilePicked"
    />

    <GroupManagerModal
      :open="groupsOpen"
      kind="rule"
      :source="source.groupsSource"
      :project-count="projectCount"
      :items="state.items"
      @close="groupsOpen = false"
      @changed="refresh"
    />
  </div>
</template>
