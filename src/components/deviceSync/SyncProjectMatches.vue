<script setup lang="ts">
// The other machine's projects in the review step of a device sync: the ones that need a pick
// (several local candidates, a same-named project whose repos differ, two source projects on one
// local project, no match) or that this sync creates here, with a select of this machine's
// projects, "Create on this machine" or "Skip", then the matched ones folded. A pick re-analyses the sync and is remembered for that machine once applied.
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { ChevronDown, ChevronRight, FolderGit2 } from 'lucide-vue-next'
import { AppSelect, Badge } from '@/components/ui'
import {
  projectChoiceOptions, projectChoiceValue, projectGroups,
  type LocalProjectRef, type PlanSummary, type ProjectMatch,
} from '@/lib/deviceSync'

const props = defineProps<{
  plan: Pick<PlanSummary, 'projects' | 'localProjects' | 'categories'>
  /** Name of the other machine. */
  name: string
  /** A pick is being re-analysed. */
  busy: boolean
}>()
const emit = defineEmits<{ pick: [sourceKey: string, localId: string] }>()

const { t } = useI18n()
const groups = computed(() => projectGroups(props.plan))
const locals = computed<LocalProjectRef[]>(() => props.plan.localProjects ?? [])
const showMatched = ref(false)

const tone = (m: ProjectMatch) => (m.status === 'unmatched' || m.status === 'skipped' ? 'neutral' : m.status === 'mapped' || m.status === 'repo' || m.status === 'name' || m.status === 'create' ? 'success' : 'warning')

function options(m: ProjectMatch) {
  return projectChoiceOptions(m, locals.value, t('deviceSync.projects.skip'), t('deviceSync.projects.create'))
}
</script>

<template>
  <section v-if="groups.ask.length || groups.matched.length" class="space-y-2">
    <div class="space-y-0.5">
      <h4 class="text-xs font-medium">
        {{ t('deviceSync.projects.title') }}
        <span v-if="groups.ask.length" class="tabular-nums text-muted-foreground">· {{ groups.ask.length }}</span>
      </h4>
      <p v-if="groups.ask.length" class="text-meta text-muted-foreground">{{ t('deviceSync.projects.help', { name }) }}</p>
    </div>
    <ul v-if="groups.ask.length" class="space-y-1.5">
      <li v-for="m in groups.ask" :key="m.sourceKey" class="flex flex-wrap items-center gap-2 rounded-md border border-border px-2.5 py-1.5">
        <FolderGit2 class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
        <div class="min-w-0 flex-1">
          <p class="truncate text-xs font-medium">{{ m.sourceName }}</p>
          <p class="text-meta text-muted-foreground">
            {{ t(`deviceSync.projects.status.${m.status}`, { name, project: m.candidates[0]?.name ?? '' }) }}
            <template v-if="m.items"> · {{ t('deviceSync.projects.items', { n: m.items }, m.items) }}</template>
          </p>
        </div>
        <AppSelect
          size="xs"
          class="w-44"
          :model-value="projectChoiceValue(m)"
          :options="options(m)"
          :disabled="busy"
          :label="t('deviceSync.projects.target', { project: m.sourceName })"
          @update:model-value="emit('pick', m.sourceKey, $event)"
        />
      </li>
    </ul>
    <button
      v-if="groups.matched.length"
      type="button"
      class="flex items-center gap-1 text-meta text-muted-foreground hover:text-foreground"
      :aria-expanded="showMatched"
      @click="showMatched = !showMatched"
    >
      <ChevronDown v-if="showMatched" class="h-3 w-3" :stroke-width="2" />
      <ChevronRight v-else class="h-3 w-3" :stroke-width="2" />
      {{ t('deviceSync.projects.matched', { n: groups.matched.length }) }}
    </button>
    <ul v-if="showMatched && groups.matched.length" class="space-y-1">
      <li v-for="m in groups.matched" :key="m.sourceKey" class="flex flex-wrap items-center gap-2 px-2.5 py-1">
        <div class="min-w-0 flex-1">
          <p class="truncate text-xs">{{ m.sourceName }}</p>
        </div>
        <Badge size="xs" :tone="tone(m)">{{ t(`deviceSync.projects.status.${m.status}`, { name, project: m.localName ?? '' }) }}</Badge>
        <AppSelect
          size="xs"
          class="w-44"
          :model-value="projectChoiceValue(m)"
          :options="options(m)"
          :disabled="busy"
          :label="t('deviceSync.projects.target', { project: m.sourceName })"
          @update:model-value="emit('pick', m.sourceKey, $event)"
        />
      </li>
    </ul>
  </section>
</template>
