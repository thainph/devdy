<script setup lang="ts">
/**
 * Projects (web): the desktop's Projects page (views/ProjectsView.vue) on the
 * Host's projects — the same header, name search and card grid
 * (components/projects/*), the footer chips from `project_list.links`.
 * View-only: no Add / Remove / reorder, and no Open in VS Code / Finder /
 * Terminal (the Host's machine). A card opens the project's tab; its toolbar
 * opens the project in Delivery Radar or its settings, which here are the
 * per-project switches (ProjectSettingsView). Everything else in project
 * settings stays on the desktop.
 */
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Radar, Settings } from 'lucide-vue-next'
import { useWorkspaceTabsStore } from '@/stores/workspaceTabs'
import { Button, PageHeader, PageHeaderSearch } from '@/components/ui'
import ProjectCard from '@/components/projects/ProjectCard.vue'
import ProjectsEmpty from '@/components/projects/ProjectsEmpty.vue'
import ProjectsNoMatch from '@/components/projects/ProjectsNoMatch.vue'
import { buildProjectChips, searchProjects, type ProjectCardChip } from '@/lib/projectCards'
import { chipInputFromLinks } from '@/lib/remoteDesktop/projectLinks'
import { useControllerSession } from '../../session'
import type { PaneEmits, PaneProps } from '../panes'
import { useSurfaceRouter } from '../surfaceRouter'
import ProjectSettingsView from './ProjectSettingsView.vue'

const props = defineProps<PaneProps>()
const emit = defineEmits<PaneEmits>()

const { t } = useI18n()
const session = useControllerSession()
const router = useSurfaceRouter()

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
</script>

<template>
  <section class="h-full min-h-0 text-foreground" data-pane-key="projects">
    <ProjectSettingsView
      v-if="settingsProject"
      :project="settingsProject"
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
        </template>
      </PageHeader>

      <!-- Content -->
      <div class="flex-1 overflow-auto p-3 @[40rem]/screen:p-6">
        <ProjectsEmpty
          v-if="projects.length === 0"
          :title="t('projects.emptyTitle')"
          :hint="t('remoteDesktop.projects.emptyHint')"
        />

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
              </template>
            </ProjectCard>
          </div>
        </template>
      </div>
    </div>
  </section>
</template>
