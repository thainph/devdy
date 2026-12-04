<script setup lang="ts">
/**
 * Projects (web): the Host's projects, view-only, with each project's switches
 * — MCP servers, skills, rules, VPS servers, accounts — on the phone's
 * Setting screens (ProjectTogglesView, `project_toggles_get/set`). Project
 * settings stay editable on the desktop alone. Opening a project shows its tab.
 */
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { ArrowRight, FolderOpen } from 'lucide-vue-next'
import { useWorkspaceTabsStore } from '@/stores/workspaceTabs'
import { hostHas } from '../../protocol'
import { useControllerSession } from '../../session'
import { TOGGLE_GROUPS, type ToggleGroup } from '../../settingsMenu'
import ProjectTogglesView from '../../components/ProjectTogglesView.vue'
import type { PaneEmits, PaneProps } from '../panes'
import { createShellSource } from '../sources/shell'
import { useSurfaceRouter } from '../surfaceRouter'

defineProps<PaneProps>()
defineEmits<PaneEmits>()

const { t } = useI18n()
const session = useControllerSession()
const { runStore, dataStore } = session
const source = createShellSource(session)
const router = useSurfaceRouter()

const projects = computed(() => runStore.state.projectList)
const hasData = computed(() => hostHas(session.hostFeatures.value, 'data'))

const GROUPS: { id: ToggleGroup; labelKey: string }[] = [
  { id: 'mcp', labelKey: 'controller.projectToggles.mcp' },
  { id: 'skill', labelKey: 'controller.projectToggles.skills' },
  { id: 'rule', labelKey: 'controller.projectToggles.rules' },
  { id: 'server', labelKey: 'controller.projectToggles.servers' },
  { id: 'account', labelKey: 'controller.projectToggles.accounts' },
]
const group = ref<ToggleGroup>('mcp')

/** The project shown (its switches fetched); the first one until picked. */
const selectedId = ref<string | null>(dataStore.state.togglesProjectId)
const selected = computed(() => projects.value.find((p) => p.id === selectedId.value) ?? null)

function select(projectId: string): void {
  selectedId.value = projectId
  if (hasData.value && dataStore.state.togglesProjectId !== projectId) dataStore.loadToggles(projectId)
}

watch(
  projects,
  (list) => {
    if (!list.length) return
    if (!selectedId.value || !list.some((p) => p.id === selectedId.value)) select(list[0].id)
  },
  { immediate: true },
)

/** "on / total" per group for the selected project, once its switches are in. */
const counts = computed<Partial<Record<ToggleGroup, string>>>(() => {
  const tg = dataStore.state.toggles
  if (!tg || tg.project_id !== selectedId.value) return {}
  const lists = {
    // The built-in Devdy server is one of the MCP switches (ProjectTogglesView lists it).
    mcp: [...tg.mcp_servers, tg.builtin_devdy],
    skill: tg.skills,
    rule: tg.rules,
    server: tg.servers,
    account: [...tg.claude_accounts, ...tg.github_accounts, ...tg.gitlab_accounts, ...tg.aws_accounts, ...tg.azure_accounts],
  }
  const out: Partial<Record<ToggleGroup, string>> = {}
  for (const g of Object.keys(TOGGLE_GROUPS) as ToggleGroup[]) {
    const items = lists[g]
    out[g] = `${items.filter((i) => i.enabled).length}/${items.length}`
  }
  return out
})

/** Its project tab (the last session viewed there, if any). */
function openProject(projectId: string): void {
  const lastRunId = useWorkspaceTabsStore().tabs.find((tab) => tab.projectId === projectId)?.lastRunId ?? null
  router.open({ kind: 'project', projectId, runId: lastRunId })
}
</script>

<template>
  <section class="flex h-full min-h-0 flex-col text-foreground" data-pane-key="projects">
    <header class="flex h-[52px] shrink-0 items-center gap-2 border-b border-border/50 px-6">
      <FolderOpen class="h-4 w-4 text-primary" :stroke-width="1.75" />
      <h2 class="text-[15px] font-semibold">{{ t('nav.projects') }}</h2>
      <span class="text-meta text-muted-foreground tabular-nums">{{ projects.length }}</span>
      <span class="ml-auto text-meta text-muted-foreground">{{ t('remoteDesktop.projects.viewOnly') }}</span>
    </header>

    <div class="flex min-h-0 flex-1">
      <!-- The projects: pick one to see its switches. -->
      <nav class="list-sidebar flex w-[280px] shrink-0 flex-col overflow-y-auto border-r border-border/50 p-2" :aria-label="t('nav.projects')">
        <p v-if="!projects.length" class="px-3 py-6 text-center text-sm text-muted-foreground">
          {{ t('controller.projectToggles.noProjects') }}
        </p>
        <div
          v-for="p in projects"
          :key="p.id"
          class="group flex items-center gap-2 rounded-lg px-3 py-2"
          :class="p.id === selectedId ? 'bg-primary/15' : 'hover:bg-accent/50'"
        >
          <button
            type="button"
            class="flex min-w-0 flex-1 cursor-pointer items-center gap-2.5 text-left"
            :aria-current="p.id === selectedId ? 'true' : undefined"
            data-project-row
            @click="select(p.id)"
          >
            <span
              class="h-2 w-2 shrink-0 rounded-full"
              :class="
                source.projectStates.value[p.id]?.pending
                  ? 'bg-warning'
                  : source.projectStates.value[p.id]?.running
                    ? 'bg-primary'
                    : 'bg-muted-foreground/40'
              "
            />
            <span class="min-w-0 flex-1">
              <span class="block truncate text-sm font-medium">{{ p.name }}</span>
              <span class="block truncate font-mono text-2xs text-muted-foreground">{{ p.path }}</span>
            </span>
          </button>
          <button
            type="button"
            class="flex h-6 w-6 shrink-0 cursor-pointer items-center justify-center rounded-md text-muted-foreground opacity-0 hover:bg-foreground/10 hover:text-foreground group-hover:opacity-100 focus-visible:opacity-100"
            :title="t('remoteDesktop.projects.open')"
            :aria-label="t('remoteDesktop.projects.open')"
            @click="openProject(p.id)"
          >
            <ArrowRight class="h-3.5 w-3.5" :stroke-width="2" />
          </button>
        </div>
      </nav>

      <!-- The selected project's switches, one group at a time. -->
      <div v-if="selected" class="flex min-w-0 flex-1 flex-col">
        <div class="flex shrink-0 flex-wrap items-center gap-3 border-b border-border/50 px-6 py-3">
          <h3 class="min-w-0 truncate text-sm font-semibold">{{ selected.name }}</h3>
          <div class="ml-auto flex rounded-full bg-foreground/[0.06] p-0.5" role="tablist">
            <button
              v-for="g in GROUPS"
              :key="g.id"
              type="button"
              role="tab"
              :aria-selected="group === g.id"
              class="flex h-7 cursor-pointer items-center gap-1.5 rounded-full px-3 text-meta font-medium"
              :class="group === g.id ? 'bg-background text-foreground shadow-sm' : 'text-muted-foreground hover:text-foreground'"
              @click="group = g.id"
            >
              {{ t(g.labelKey) }}
              <span v-if="counts[g.id]" class="tabular-nums text-muted-foreground">{{ counts[g.id] }}</span>
            </button>
          </div>
        </div>
        <p v-if="!hasData" class="px-6 py-10 text-center text-sm text-muted-foreground">
          {{ t('remoteDesktop.projects.noToggles') }}
        </p>
        <div v-else class="mx-auto w-full max-w-3xl min-h-0 flex-1">
          <ProjectTogglesView
            :group="group"
            :projects="projects"
            :toggles="dataStore.state.toggles"
            :project-id="selectedId"
            :error="dataStore.state.error"
            :failed="dataStore.state.failed.toggles"
            @select="select"
            @set="dataStore.setToggle"
            @clear-error="dataStore.clearError()"
          />
        </div>
      </div>
    </div>
  </section>
</template>
