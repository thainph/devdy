<script setup lang="ts">
/**
 * A project's Setting (Project tab → a card's Setting): the desktop project
 * settings' sections as a menu, each row opening its switch screen
 * (ProjectTogglesView) with its "on / total" count once the switches are in.
 * Only the switch sections: the desktop's Overview, board, skill / rule groups
 * and tool permissions stay on the desktop (the footer says so).
 */
import { computed, watch, type Component } from 'vue'
import { useI18n } from 'vue-i18n'
import { ChevronRight, Cloud, CloudCog, CloudLightning, Github, Gitlab, Puzzle, Rocket, ScrollText, Server, UserCircle } from 'lucide-vue-next'
import type { ProjectTogglesKind } from '../protocol'
import { toggleGroupTitle, toggleRows, type ToggleGroup } from '../settingsMenu'

const props = defineProps<{
  projectId: string
  /** Switches of the loaded project; null while loading. */
  toggles: ProjectTogglesKind | null
}>()

const emit = defineEmits<{
  open: [group: ToggleGroup]
  /** Fetch this project's switches. */
  select: [projectId: string]
}>()

const { t } = useI18n()

watch(
  () => props.projectId,
  (pid) => {
    if (props.toggles?.project_id !== pid) emit('select', pid)
  },
  { immediate: true },
)

const SECTIONS: { id: ToggleGroup; icon: Component }[] = [
  { id: 'skill', icon: Puzzle },
  { id: 'rule', icon: ScrollText },
  { id: 'mcp', icon: Server },
  { id: 'server', icon: Rocket },
  { id: 'github', icon: Github },
  { id: 'gitlab', icon: Gitlab },
  { id: 'aws', icon: Cloud },
  { id: 'azure', icon: CloudCog },
  { id: 'cloudflare', icon: CloudLightning },
  { id: 'claude', icon: UserCircle },
]

/** "on / total" per screen, once the project's switches are in. */
const counts = computed<Partial<Record<ToggleGroup, string>>>(() => {
  const tg = props.toggles
  if (!tg || tg.project_id !== props.projectId) return {}
  const out: Partial<Record<ToggleGroup, string>> = {}
  for (const s of SECTIONS) {
    const rows = toggleRows(tg, s.id)
    out[s.id] = `${rows.filter((r) => r.enabled).length}/${rows.length}`
  }
  return out
})

const row =
  'flex w-full cursor-pointer items-center gap-2.5 px-3 py-2.5 border-b border-border/60 last:border-b-0 text-left text-sm font-medium'
</script>

<template>
  <main class="h-full min-h-0 overflow-auto px-3 py-3 text-foreground">
    <div class="ui-card overflow-hidden rounded-xl border border-border bg-card">
      <button
        v-for="s in SECTIONS"
        :key="s.id"
        type="button"
        :class="row"
        :data-project-section="s.id"
        @click="emit('open', s.id)"
      >
        <component :is="s.icon" class="h-4 w-4 shrink-0 text-muted-foreground" :stroke-width="2" />
        <span class="min-w-0 flex-1 truncate">{{ t(toggleGroupTitle(s.id)) }}</span>
        <span v-if="counts[s.id]" class="shrink-0 text-xs tabular-nums text-muted-foreground">{{ counts[s.id] }}</span>
        <ChevronRight class="h-4 w-4 shrink-0 text-muted-foreground" :stroke-width="2" />
      </button>
    </div>
    <p class="mt-3 px-1 text-xs text-muted-foreground">{{ t('controller.projects.desktopOnly') }}</p>
  </main>
</template>
