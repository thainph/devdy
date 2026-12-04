<script setup lang="ts">
/**
 * Projects (web): the desktop's Projects page (views/ProjectsView.vue) on the
 * Host's projects — the same header, name search and card grid
 * (components/projects/*), the footer chips from `project_list.links`.
 * On a Host with `project_admin`: Add Project (header and empty state) and
 * Remove on each card, as on the desktop. A folder cannot be picked on the
 * Host's machine from here, so Add asks for its path first (the Host checks
 * it: an existing folder inside the Host user's home) and then shows the
 * desktop's dialog (components/projects/ProjectAddForm) with what it found.
 * No reorder and no Open in VS Code / Finder / Terminal (the Host's machine).
 * A card opens the project's tab; its toolbar opens the project in Delivery
 * Radar or its settings (ProjectSettingsView).
 */
import { computed, nextTick, onBeforeUnmount, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { FolderOpen, Plus, Radar, Settings, Trash2 } from 'lucide-vue-next'
import { useWorkspaceTabsStore } from '@/stores/workspaceTabs'
import { Button, Input, Modal, PageHeader, PageHeaderButton, PageHeaderSearch } from '@/components/ui'
import ProjectCard from '@/components/projects/ProjectCard.vue'
import ProjectsEmpty from '@/components/projects/ProjectsEmpty.vue'
import ProjectsNoMatch from '@/components/projects/ProjectsNoMatch.vue'
import ProjectAddForm, { pendingRepos, type PendingRepo } from '@/components/projects/ProjectAddForm.vue'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'
import { buildProjectChips, searchProjects, type ProjectCardChip } from '@/lib/projectCards'
import { chipInputFromLinks } from '@/lib/remoteDesktop/projectLinks'
import type { ProjectDetectedKind } from '@/lib/remoteDesktop/projectAdmin'
import { useControllerSession } from '../../session'
import type { PaneEmits, PaneProps } from '../panes'
import { useSurfaceRouter } from '../surfaceRouter'
import { createProjectAdminSource } from '../sources/projectAdmin'
import ProjectSettingsView from './ProjectSettingsView.vue'

const props = defineProps<PaneProps>()
const emit = defineEmits<PaneEmits>()

const { t } = useI18n()
const session = useControllerSession()
const router = useSurfaceRouter()
const { confirm } = useConfirm()
const { toast } = useToast()
const admin = createProjectAdminSource(session)
onBeforeUnmount(() => admin.dispose())

const projects = computed(() => session.runStore.state.projectList)

// --- Search ------------------------------------------------------------------
// Name only, accent- and case-insensitive, as on the desktop.
const search = ref('')
const searching = computed(() => search.value.trim() !== '')
const visibleProjects = computed(() => searchProjects(projects.value, search.value))

const projectChips = computed(() => {
  const map: Record<string, ProjectCardChip[]> = {}
  for (const p of projects.value) map[p.id] = buildProjectChips(chipInputFromLinks(p.links), t('projects.unknownAccount'))
  return map
})

/** Its project tab (the last session viewed there, if any). */
function openProject(projectId: string): void {
  const lastRunId = useWorkspaceTabsStore().tabs.find((tab) => tab.projectId === projectId)?.lastRunId ?? null
  router.open({ kind: 'project', projectId, runId: lastRunId })
}

/** The project whose settings show in place of the grid (the desktop's
 * `/projects/:id/settings`); null: the grid. */
const settingsId = ref<string | null>(null)
// Opened on one project's settings (a project tab's menu: `?settings=<id>`).
watch(
  () => (props.surface.kind === 'page' ? (props.surface.params?.settings ?? null) : null),
  (id) => {
    if (id) settingsId.value = id
  },
  { immediate: true },
)
const settingsProject = computed(() => projects.value.find((p) => p.id === settingsId.value) ?? null)

// --- Add project ---------------------------------------------------------------
// Step 1 (`choosing`): the folder's path, standing in for the desktop's folder
// picker. Step 2 (`pending`): the desktop's dialog with what the Host found.
const choosing = ref(false)
const pathInput = ref('')
const pathError = ref<string | null>(null)
const detecting = ref(false)
const adding = ref(false)
const pending = ref<ProjectDetectedKind | null>(null)
const pendingName = ref('')
const pendingRows = ref<PendingRepo[]>([])

function handleAdd(): void {
  pathInput.value = ''
  pathError.value = null
  pending.value = null
  choosing.value = true
  // The dialog keeps focus on a field that already has it.
  void nextTick(() => document.getElementById('web-add-project-path')?.focus())
}

async function detectFolder(): Promise<void> {
  const path = pathInput.value.trim()
  if (!path || detecting.value) return
  detecting.value = true
  pathError.value = null
  const r = await admin.detect(path)
  detecting.value = false
  const info = admin.state.detected
  if (!r.ok || !info) {
    pathError.value = r.error ?? t('remoteDesktop.projects.errors.failed')
    return
  }
  pending.value = info
  pendingName.value = info.name
  pendingRows.value = pendingRepos(info.repos)
  choosing.value = false
}

function cancelAdd(): void {
  choosing.value = false
  pending.value = null
  pendingRows.value = []
  admin.clearDetected()
}

async function confirmAdd(): Promise<void> {
  if (!pending.value) return
  adding.value = true
  const repos = pendingRows.value
    .filter((r) => r.name.trim())
    .map((r) => ({
      name: r.name.trim(),
      // Inside the project folder (a pasted URL's repo is the folder itself);
      // the Host checks it.
      ...(r.path ? { path: r.path } : {}),
      provider: r.provider,
      github_owner: r.github_owner || null,
      github_repo: r.github_repo || null,
      gitlab_project_path: r.gitlab_project_path || null,
    }))
  const r = await admin.add({ path: pending.value.path, name: pendingName.value.trim(), repos })
  adding.value = false
  if (!r.ok) {
    toast.error(r.error ?? '')
    return
  }
  cancelAdd()
  toast.success(t('projects.toastAdded'))
  if (r.itemId) openProject(r.itemId)
}

// --- Remove project ------------------------------------------------------------
async function handleRemove(project: { id: string; name: string }): Promise<void> {
  if (!(await confirm({
    title: t('projects.confirmRemoveTitle'),
    message: t('projects.confirmRemoveMessage', { name: project.name }),
    confirmLabel: t('common.remove'),
  }))) return
  const r = await admin.remove(project.id)
  if (r.ok) toast.success(t('projects.toastDeleted'))
  else toast.error(r.error ?? '')
}
</script>

<template>
  <section class="h-full min-h-0 text-foreground" data-pane-key="projects">
    <ProjectSettingsView
      v-if="settingsProject"
      :project="settingsProject"
      :admin="admin"
      @back="settingsId = null; emit('set-params', {})"
    />

    <div v-else class="@container/screen flex flex-col h-full">
      <!-- Header -->
      <PageHeader
        :title="t('projects.title')"
        :count="projects.length > 0
          ? (searching ? `${visibleProjects.length}/${projects.length}` : projects.length)
          : null"
      >
        <template #actions>
          <PageHeaderSearch
            v-if="projects.length > 0"
            v-model="search"
            :placeholder="t('projects.searchPlaceholder')"
            :clear-label="t('projects.clearSearch')"
          />
          <PageHeaderButton
            v-if="admin.available.value"
            variant="primary"
            :label="detecting ? t('projects.detecting') : adding ? t('projects.adding') : t('projects.addProject')"
            :disabled="adding || detecting"
            @click="handleAdd"
          >
            <Plus class="h-3.5 w-3.5" :stroke-width="2" />
          </PageHeaderButton>
        </template>
      </PageHeader>

      <!-- Content -->
      <div class="flex-1 overflow-auto p-3 @[40rem]/screen:p-6">
        <ProjectsEmpty
          v-if="projects.length === 0"
          :title="t('projects.emptyTitle')"
          :hint="admin.available.value ? t('projects.emptyHint') : t('remoteDesktop.projects.emptyHint')"
        >
          <template v-if="admin.available.value" #action>
            <Button class="mt-4" @click="handleAdd">
              <Plus class="h-3.5 w-3.5" :stroke-width="2" />
              {{ t('projects.addProject') }}
            </Button>
          </template>
        </ProjectsEmpty>

        <template v-else>
          <ProjectsNoMatch v-if="visibleProjects.length === 0" @clear="search = ''" />

          <div v-else class="grid grid-cols-1 @[36rem]/screen:grid-cols-2 @[80rem]/screen:grid-cols-3 gap-3">
            <ProjectCard
              v-for="{ project } in visibleProjects"
              :key="project.id"
              :name="project.name"
              :path="project.path"
              :chips="projectChips[project.id] ?? []"
              data-project-row
              @open="openProject(project.id)"
            >
              <template #actions>
                <Button
                  variant="ghost"
                  size="icon-sm"
                  :title="t('projects.radar')"
                  :aria-label="t('projects.radar')"
                  @click="router.openSurface('radar', { project: project.id })"
                >
                  <Radar class="h-3.5 w-3.5" :stroke-width="1.75" />
                </Button>
                <Button
                  variant="ghost"
                  size="icon-sm"
                  :title="t('projects.projectSettings')"
                  :aria-label="t('projects.projectSettings')"
                  @click="settingsId = project.id"
                >
                  <Settings class="h-3.5 w-3.5" :stroke-width="1.75" />
                </Button>
                <Button
                  v-if="admin.available.value"
                  variant="destructive-ghost"
                  size="icon-sm"
                  :title="t('projects.removeProject')"
                  :aria-label="t('projects.removeProject')"
                  @click="handleRemove(project)"
                >
                  <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
                </Button>
              </template>
            </ProjectCard>
          </div>
        </template>
      </div>
    </div>

    <!-- Add project: the folder first (no picker on the Host's machine) -->
    <Modal :open="choosing" size="md" :title="t('projects.addProject')" @close="cancelAdd">
      <form class="px-5 py-5 flex flex-col gap-1.5" data-add-project-path @submit.prevent="detectFolder">
        <label for="web-add-project-path" class="block text-xs text-muted-foreground">{{ t('projects.path') }}</label>
        <div class="relative">
          <FolderOpen class="absolute left-2.5 top-1/2 -translate-y-1/2 h-3.5 w-3.5 text-muted-foreground pointer-events-none" :stroke-width="1.5" />
          <Input
            id="web-add-project-path"
            v-model="pathInput"
            class="pl-8 font-mono"
            :placeholder="t('remoteDesktop.projects.pathPlaceholder')"
            :invalid="!!pathError"
          />
        </div>
        <p v-if="pathError" class="text-meta text-destructive" role="alert">{{ pathError }}</p>
        <p v-else class="text-meta text-muted-foreground">{{ t('remoteDesktop.projects.pathHint') }}</p>
      </form>
      <template #footer>
        <Button variant="ghost" @click="cancelAdd">{{ t('common.cancel') }}</Button>
        <Button :disabled="detecting || !pathInput.trim()" @click="detectFolder">
          {{ detecting ? t('projects.detecting') : t('remoteDesktop.projects.continue') }}
        </Button>
      </template>
    </Modal>

    <!-- Add project: the desktop's dialog -->
    <Modal :open="!!pending" size="md" scroll-body :title="t('projects.addProject')" @close="cancelAdd">
      <ProjectAddForm
        v-if="pending"
        v-model:name="pendingName"
        v-model:repos="pendingRows"
        :path="pending.path"
        :auto-detected="pending.repos.length"
      />
      <template #footer>
        <Button variant="ghost" @click="cancelAdd">{{ t('common.cancel') }}</Button>
        <Button :disabled="adding || !pendingName.trim()" @click="confirmAdd">
          <Plus class="h-3.5 w-3.5" :stroke-width="2" />
          {{ adding ? t('projects.adding') : t('projects.addProject') }}
        </Button>
      </template>
    </Modal>
  </section>
</template>
