<script setup lang="ts">
/**
 * The desktop layout's Skills screen (host feature `skills_rules`): the
 * desktop's SkillsView over the Host's library actions — the same sidebar,
 * detail pane (components/skills/SkillDetail) and group manager, fed through
 * ../sources/library. The selection lives in the pane's params (`?id=` /
 * `?new=1`), as the desktop keeps it in its URL. Import picks a ZIP in the
 * browser and Export downloads one; the skill folder (Open in Finder) stays on
 * the desktop.
 */
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Layers, Plus, Puzzle, RefreshCw, Upload } from 'lucide-vue-next'
import { byNewest, byText, type ListSort } from '@/lib/listGroups'
import type { ListFilterDef, ListFilterValues } from '@/lib/listSidebarView'
import { savedWithoutFolderNames } from '@/lib/savedWithoutFolder'
import { FILTER_UNGROUPED, buildSkillGroups } from '@/lib/skillRows'
import { MAX_SKILL_ARCHIVE_BYTES } from '@/lib/remoteDesktop/library'
import type { Skill } from '@/stores/skills'
import { Badge, Button, DropdownItem } from '@/components/ui'
import GroupManagerModal from '@/components/GroupManagerModal.vue'
import ListDetailSidebar from '@/components/listDetail/ListDetailSidebar.vue'
import DetailEmpty from '@/components/listDetail/DetailEmpty.vue'
import SkillDetail from '@/components/skills/SkillDetail.vue'
import { provideListPane } from '@/composables/useListPane'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'
import { useControllerSession } from '../../session'
import { createLibrarySource } from '../sources/library'
import { downloadBase64, readFileBase64 } from '../libraryFiles'
import type { PaneEmits, PaneProps } from '../panes'

const props = defineProps<PaneProps>()
const emit = defineEmits<PaneEmits>()

const { t } = useI18n()
provideListPane('skills', { autoHide: true })
const session = useControllerSession()
const source = createLibrarySource(session, 'skill')
onBeforeUnmount(() => source.dispose())
const { confirm } = useConfirm()
const { toast } = useToast()

const state = source.state
const projectCount = computed(() => session.runStore.state.projectList.length)

const deletingId = ref<string | null>(null)
const applyingId = ref<string | null>(null)
/** Item id being re-applied, 'all' for the header action, null when idle. */
const reapplyingId = ref<string | null>(null)
const importingZip = ref(false)
const groupsOpen = ref(false)
const search = ref('')
/** `group`: '' = all groups, a group id, or FILTER_UNGROUPED. */
const filters = ref<ListFilterValues>({ group: '' })
const targetLabel = computed<Record<string, string>>(() => ({
  claude: t('skills.editor.targetClaude'),
  codex: t('skills.editor.targetCodex'),
  both: t('skills.editor.targetBoth'),
}))

const rowGroups = computed(() =>
  buildSkillGroups(state.items, state.itemGroups, state.groups, {
    search: search.value,
    group: filters.value.group ?? '',
    ungroupedLabel: t('groups.ungrouped'),
  }),
)

type SkillListRow = (typeof rowGroups.value)[number]['rows'][number]
const sorts = computed<ListSort<SkillListRow>[]>(() => [
  { value: 'name', label: t('common.sortByName'), compare: byText((r) => r.skill.name) },
  { value: 'updated', label: t('common.sortByUpdated'), compare: byNewest((r) => r.skill.updated_at) },
])

const filterDefs = computed<ListFilterDef[]>(() =>
  state.groups.length === 0
    ? []
    : [{
        key: 'group',
        title: t('listPane.filterGroup'),
        options: [
          ...state.groups.map((g) => ({ value: g.id, label: g.name, count: g.member_count })),
          { value: FILTER_UNGROUPED, label: t('groups.ungrouped') },
        ],
      }],
)

function groupsOf(skillId: string) {
  const ids = state.itemGroups[skillId] ?? []
  return state.groups.filter((g) => ids.includes(g.id))
}

function groupById(id: string) {
  return state.groups.find((g) => g.id === id)
}

// ── Selection (pane params) ─────────────────────────────────────────────────

function param(key: string): string | null {
  const v = props.surface.kind === 'page' ? props.surface.params?.[key] : undefined
  return typeof v === 'string' && v ? v : null
}

const selectedId = ref<string | null>(param('id'))
const isNew = ref(!selectedId.value && param('new') === '1')
const selectedSkill = computed(() => state.items.find((s) => s.id === selectedId.value) ?? null)
/** Remounts the detail per selection: fresh editor, fresh dirty baseline. */
const detailKey = computed(() => selectedId.value ?? (isNew.value ? 'new' : null))
const detailRef = ref<InstanceType<typeof SkillDetail> | null>(null)

function setSelection(id: string | null, draft = false) {
  selectedId.value = id
  isNew.value = draft && !id
  emit('set-params', id ? { id } : draft ? { new: '1' } : {})
}

async function confirmDiscard(): Promise<boolean> {
  if (!detailRef.value?.dirty) return true
  return confirm({
    title: t('skills.detail.discardTitle'),
    message: t('skills.detail.discardMessage'),
    confirmLabel: t('skills.detail.discard'),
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

async function select(id: string | null) {
  if (id === selectedId.value && !isNew.value) return
  if (!(await confirmDiscard())) return
  setSelection(id)
}

async function openNew() {
  if (isNew.value && !detailRef.value?.dirty) return
  if (!(await confirmDiscard())) return
  setSelection(null, true)
}

function onSaved(skill: Skill, created: boolean) {
  if (created) setSelection(skill.id)
}

// The selected skill vanished (deleted elsewhere, e.g. by the AI).
watch(
  () => state.items,
  (list) => {
    if (state.loaded && selectedId.value && !list.some((s) => s.id === selectedId.value)) setSelection(null)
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

async function handleApplyToAll(skill: Skill) {
  const total = projectCount.value
  if (total === 0) {
    toast.error(t('skills.list.toastNoProjects'))
    return
  }
  if (!(await confirm({
    title: t('skills.list.confirmApplyTitle'),
    message: t('skills.list.confirmApplyMessage', { name: skill.name, count: total, project: t(total === 1 ? 'skills.list.project' : 'skills.list.projects') }),
    confirmLabel: t('skills.list.confirmApplyConfirm'),
    variant: 'primary',
  }))) return
  applyingId.value = skill.id
  try {
    const result = await source.applyToAll(skill.id)
    const pending = savedWithoutFolderNames(result.saved_without_folder)
    if (result.failures.length === 0 && result.applied === 0 && pending.length) {
      // Only projects without a folder here: the info toast below says it all.
    } else if (result.failures.length === 0) {
      toast.success(t('skills.list.toastApplied', { name: skill.name, count: result.applied, project: t(result.applied === 1 ? 'skills.list.project' : 'skills.list.projects') }))
    } else {
      toast.error(t('skills.list.toastAppliedPartial', { applied: result.applied, project: t(result.applied === 1 ? 'skills.list.project' : 'skills.list.projects'), failed: result.failures.length, details: failedLines(result.failures) }))
    }
    if (pending.length) toast.info(t('misc.savedWithoutFolder.many', { projects: pending.join(', ') }), 5000)
  } catch (e) {
    toast.error((e as Error).message)
  } finally {
    applyingId.value = null
  }
}

/** Re-write one skill (or all of them) into the projects it is already applied to. */
async function handleReapply(skill?: Skill) {
  if (!(await confirm({
    title: skill ? t('skills.list.confirmReapplyTitle') : t('skills.list.confirmReapplyAllTitle'),
    message: skill ? t('skills.list.confirmReapplyMessage', { name: skill.name }) : t('skills.list.confirmReapplyAllMessage'),
    confirmLabel: t('skills.list.confirmReapplyConfirm'),
    variant: 'primary',
  }))) return
  reapplyingId.value = skill?.id ?? 'all'
  try {
    const result = await source.reapply(skill?.id)
    const pending = savedWithoutFolderNames(result.saved_without_folder)
    if (result.applied === 0 && result.failures.length === 0 && pending.length) {
      // Only projects without a folder here: the info toast below says it all.
    } else if (result.applied === 0 && result.failures.length === 0) {
      toast.info(t('skills.list.toastNothingToReapply'))
    } else if (result.failures.length === 0) {
      toast.success(t('skills.list.toastReapplied', { count: result.applied }))
    } else {
      toast.error(t('skills.list.toastReappliedPartial', { applied: result.applied, failed: result.failures.length, details: failedLines(result.failures) }))
    }
    if (pending.length) toast.info(t('misc.savedWithoutFolder.many', { projects: pending.join(', ') }), 5000)
  } catch (e) {
    toast.error((e as Error).message)
  } finally {
    reapplyingId.value = null
  }
}

async function handleDelete(skill: Skill) {
  if (!(await confirm({
    title: t('skills.list.confirmDeleteTitle'),
    message: t('skills.list.confirmDeleteMessage', { name: skill.name }),
    confirmLabel: t('common.delete'),
  }))) return
  deletingId.value = skill.id
  try {
    // Its unsaved edits (if any) go with it — the delete was confirmed.
    if (selectedId.value === skill.id) setSelection(null)
    await source.remove(skill.id)
    toast.success(t('skills.list.toastDeleted'))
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
  if (file.size > MAX_SKILL_ARCHIVE_BYTES) {
    toast.error(t('remoteDesktop.library.errors.too_large'))
    return
  }
  importingZip.value = true
  try {
    const dataBase64 = await readFileBase64(file)
    const id = await source.importFile({ name: file.name, dataBase64 })
    toast.success(t('skills.list.toastImported'))
    if (id) await select(id)
  } catch (err) {
    toast.error((err as Error).message)
  } finally {
    importingZip.value = false
  }
}

async function handleExport(skill: Skill) {
  try {
    const file = await source.exportItem(skill.id)
    downloadBase64(file.file_name, file.data_base64, 'application/zip')
    toast.success(t('skills.list.toastExported'))
  } catch (e) {
    toast.error((e as Error).message)
  }
}
</script>

<template>
  <div v-if="!source.available.value" class="flex h-full" data-testid="skills-pane">
    <DetailEmpty :icon="Puzzle" :text="t('remoteDesktop.library.unavailable')" />
  </div>
  <div v-else class="relative flex h-full overflow-hidden" data-testid="skills-pane">
    <ListDetailSidebar
      v-model:search="search"
      v-model:filters="filters"
      :title="t('nav.skills')"
      :new-item-label="t('skills.list.newSkill')"
      :groups="rowGroups"
      :selected-id="selectedId"
      collapse-key="devdy.skills.collapsed"
      :filter-defs="filterDefs"
      :sorts="sorts"
      default-sort="name"
      :search-placeholder="t('skills.detail.searchPlaceholder')"
      :loading="state.loading"
      :error="state.error"
      :empty-store="!state.loading && state.items.length === 0"
      :empty-title="t('skills.list.emptyTitle')"
      :empty-hint="t('skills.list.emptyHint')"
      :busy="reapplyingId === 'all' ? t('skills.list.reapplying') : importingZip ? t('skills.list.importing') : null"
      @select="select"
      @add="openNew"
      @reload="refresh"
    >
      <template #menu>
        <DropdownItem @click="groupsOpen = true">
          <Layers class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('groups.manageSkillGroups') }}
        </DropdownItem>
        <DropdownItem
          v-if="state.items.length > 0"
          :disabled="reapplyingId !== null"
          :title="t('skills.list.reapplyAllHint')"
          @click="handleReapply()"
        >
          <RefreshCw class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ reapplyingId === 'all' ? t('skills.list.reapplying') : t('skills.list.reapplyAll') }}
        </DropdownItem>
      </template>
      <template #create>
        <DropdownItem :disabled="importingZip" :title="t('skills.detail.importHint')" @click="handleImport">
          <Upload class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ importingZip ? t('skills.list.importing') : t('skills.list.import') }}
        </DropdownItem>
      </template>

      <template #row="{ row }">
        <span class="flex min-w-0 items-center gap-1.5">
          <span class="min-w-0 truncate font-mono text-sm font-medium leading-snug">{{ row.skill.name }}</span>
          <Badge v-if="row.skill.target !== 'both'" tone="primary" size="xs" class="shrink-0 uppercase tracking-wide">{{ targetLabel[row.skill.target] }}</Badge>
          <template v-for="gid in row.otherGroupIds" :key="gid">
            <Badge v-if="groupById(gid)" :tone="groupById(gid)?.color ?? 'neutral'" size="xs" class="shrink-0">
              {{ groupById(gid)?.name }}
            </Badge>
          </template>
        </span>
        <span v-if="row.skill.description" class="mt-1 truncate text-meta text-subtle-foreground">
          {{ row.skill.description }}
        </span>
      </template>
    </ListDetailSidebar>

    <SkillDetail
      v-if="detailKey"
      ref="detailRef"
      :key="detailKey"
      :source="source.skillSource"
      :skill-id="selectedId"
      :skill="selectedSkill"
      :groups="selectedId ? groupsOf(selectedId) : []"
      :applying="applyingId === selectedId"
      :reapply-busy="reapplyingId !== null"
      :reapplying="reapplyingId === selectedId"
      :deleting="deletingId === selectedId"
      @saved="onSaved"
      @missing="setSelection(null)"
      @apply-all="selectedSkill && handleApplyToAll(selectedSkill)"
      @reapply="selectedSkill && handleReapply(selectedSkill)"
      @export="selectedSkill && handleExport(selectedSkill)"
      @delete="selectedSkill && handleDelete(selectedSkill)"
    />
    <DetailEmpty
      v-else
      :icon="Puzzle"
      :text="state.items.length ? t('skills.detail.noSelection') : t('skills.list.emptyHint')"
    >
      <div class="mt-4 flex items-center justify-center gap-2">
        <Button variant="outline" size="sm" :disabled="importingZip" @click="handleImport">
          <Upload class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ importingZip ? t('skills.list.importing') : t('skills.list.import') }}
        </Button>
        <Button size="sm" @click="openNew">
          <Plus class="h-3.5 w-3.5" :stroke-width="2" />
          {{ t('common.new') }}
        </Button>
      </div>
    </DetailEmpty>

    <input
      ref="fileInput"
      type="file"
      accept=".zip,.skill"
      :aria-label="t('skills.list.import')"
      class="hidden"
      data-testid="skills-import-input"
      @change="onFilePicked"
    />

    <GroupManagerModal
      :open="groupsOpen"
      kind="skill"
      :source="source.groupsSource"
      :project-count="projectCount"
      :items="state.items"
      @close="groupsOpen = false"
      @changed="refresh"
    />
  </div>
</template>
