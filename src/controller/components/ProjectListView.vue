<script setup lang="ts">
/**
 * The Project tab: the Host's projects as cards, like the desktop's Projects
 * page (folder icon, name, path, the footer chips of lib/projectCards) in the
 * Host's order, with a name search. Each card says how many of its sessions
 * are running and opens the project's Sessions or its Setting (the latter only
 * when the Host serves the project switches). A run whose project the list
 * lacks (an older Host that refuses `list_projects`) still gets a card, after
 * the known ones, so its sessions stay reachable. Props in, intent out.
 */
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { FolderOpen, MessageSquare, Settings2 } from 'lucide-vue-next'
import { Button } from '@/components/ui'
import ProjectCardChips from '@/components/projects/ProjectCardChips.vue'
import { buildProjectChips, searchProjects } from '@/lib/projectCards'
import { chipInputFromLinks } from '@/lib/remoteDesktop/projectLinks'
import { isRunRunning } from '@/lib/controllerRunFilter'
import ListState from './ListState.vue'
import SearchField from './SearchField.vue'
import type { ConnStatus } from '../connection'
import type { ProjectInfo, RunInfo } from '../protocol'

const props = defineProps<{
  status: ConnStatus
  projects: ProjectInfo[]
  runs: RunInfo[]
  /** The Host serves the project switches (the Setting button). */
  hasSettings: boolean
}>()

const emit = defineEmits<{
  sessions: [projectId: string]
  settings: [projectId: string]
}>()

const { t } = useI18n()

/** The Host's projects, then any project only its runs name. */
const allProjects = computed<ProjectInfo[]>(() => {
  const known = new Set(props.projects.map((p) => p.id))
  const extra: ProjectInfo[] = []
  for (const r of props.runs) {
    if (known.has(r.project_id)) continue
    known.add(r.project_id)
    extra.push({ id: r.project_id, name: r.project_name?.trim() || t('controller.browser.ungrouped'), path: '' })
  }
  return [...props.projects, ...extra]
})

const query = ref('')
/** No project list yet (still connecting): the spinner. */
const firstLoad = computed(
  () => !allProjects.value.length && props.status !== 'connected' && props.status !== 'reconnecting',
)
const emptyText = computed(() => {
  if (allProjects.value.length) return t('projects.noMatch')
  return props.status === 'reconnecting'
    ? t('controller.browser.disconnectedRetrying')
    : t('controller.projectToggles.noProjects')
})
const visible = computed(() => searchProjects(allProjects.value, query.value).map((m) => m.project))

const chips = computed(() => {
  const map: Record<string, ReturnType<typeof buildProjectChips>> = {}
  for (const p of allProjects.value) map[p.id] = buildProjectChips(chipInputFromLinks(p.links), t('projects.unknownAccount'))
  return map
})

/** Running sessions per project. */
const running = computed(() => {
  const map: Record<string, number> = {}
  for (const r of props.runs) if (isRunRunning(r)) map[r.project_id] = (map[r.project_id] ?? 0) + 1
  return map
})
</script>

<template>
  <div class="relative flex h-full min-h-0 flex-col text-foreground">
    <SearchField
      v-model="query"
      :placeholder="t('projects.searchPlaceholder')"
      :clear-label="t('controller.browser.clearSearch')"
    />

    <main class="flex-1 min-h-0 overflow-auto px-3 py-3">
      <ListState :loading="firstLoad" :empty="!visible.length" :empty-text="emptyText">

        <article
          v-for="p in visible"
          :key="p.id"
          class="ui-card mb-2.5 flex flex-col gap-2.5 rounded-xl border border-border bg-card p-3"
          :data-project-card="p.id"
        >
          <div class="flex items-start gap-3">
            <div class="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-primary/10 border border-primary/15 text-primary">
              <FolderOpen class="h-4.5 w-4.5" :stroke-width="1.75" />
            </div>
            <div class="min-w-0 flex-1">
              <div class="flex items-center gap-1.5">
                <h2 class="min-w-0 truncate text-sm font-semibold leading-tight">{{ p.name }}</h2>
                <span v-if="running[p.id]" class="ml-auto shrink-0 text-2xs font-semibold text-primary">
                  ● {{ t('controller.projects.running', { count: running[p.id] }) }}
                </span>
              </div>
              <p v-if="p.path" class="mt-1 line-clamp-2 break-all font-mono text-xs leading-relaxed text-muted-foreground">{{ p.path }}</p>
            </div>
          </div>

          <ProjectCardChips v-if="chips[p.id]?.length" :chips="chips[p.id]" />

          <div class="grid gap-2 border-t border-border/60 pt-2.5" :class="hasSettings ? 'grid-cols-2' : 'grid-cols-1'">
            <Button variant="outline" size="md" class="w-full" @click="emit('sessions', p.id)">
              <MessageSquare class="h-4 w-4" :stroke-width="2" />
              {{ t('controller.projects.sessions') }}
            </Button>
            <Button v-if="hasSettings" variant="outline" size="md" class="w-full" @click="emit('settings', p.id)">
              <Settings2 class="h-4 w-4" :stroke-width="2" />
              {{ t('controller.projects.settings') }}
            </Button>
          </div>
        </article>
      </ListState>
    </main>
  </div>
</template>
