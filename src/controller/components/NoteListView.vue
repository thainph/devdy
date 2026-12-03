<script setup lang="ts">
/**
 * Note list of the phone Controller (spec §2.B2): search, a plain-text
 * preview per note and a floating + for a new one. The project filter is the
 * tab header's dropdown (the `projectId` prop).
 *
 * Search runs on the Host (title + content), so the filter goes out as a
 * debounced `filter` event and the matching notes come back in via `notes`.
 * The current filter is a prop so it survives opening a note and coming back.
 */
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { relativeAge } from '@/lib/itemText'
import { noteDisplayTitle, noteListPreview } from '@/lib/remoteTodos'
import ControllerErrorBanner from './ControllerErrorBanner.vue'
import FabButton from './FabButton.vue'
import ListState from './ListState.vue'
import SearchField from './SearchField.vue'
import type { NoteSummary, ProjectInfo } from '../protocol'

const props = defineProps<{
  /** null until the Host answers. */
  notes: NoteSummary[] | null
  /** The last list request failed (refused / no answer). */
  failed?: boolean
  projects: ProjectInfo[]
  /** The filter last asked for. */
  projectId: string | null
  query: string
  error: string | null
}>()

const emit = defineEmits<{
  /** Ask the Host for notes matching this filter. */
  filter: [projectId: string | null, query: string]
  open: [note: NoteSummary]
  new: []
  'clear-error': []
}>()

const { t } = useI18n()

const search = ref(props.query)

onMounted(() => emit('filter', props.projectId, search.value))

// Typing is debounced so a word costs one round trip, not one per keystroke.
let timer: ReturnType<typeof setTimeout> | null = null
watch(search, (q) => {
  if (timer) clearTimeout(timer)
  timer = setTimeout(() => emit('filter', props.projectId, q), 300)
})
onBeforeUnmount(() => {
  if (timer) clearTimeout(timer)
})

const projectNames = computed(() => new Map(props.projects.map((p) => [p.id, p.name])))
const searching = computed(() => search.value.trim().length > 0)
/** The Host sends the start of the body; flatten it for one or two lines. */
function previewOf(note: NoteSummary): string {
  return noteListPreview({ title: note.title, content: note.preview })
}
</script>

<template>
  <div class="relative flex h-full min-h-0 flex-col text-foreground">

    <ControllerErrorBanner v-if="error" :message="error" @dismiss="emit('clear-error')" />

    <SearchField
      v-model="search"
      :placeholder="t('controller.notes.searchPlaceholder')"
      :clear-label="t('controller.notes.clearSearch')"
    />

    <main class="flex-1 min-h-0 overflow-auto px-3 pt-3 pb-24">
      <ListState
        :failed="notes === null && failed"
        :loading="notes === null"
        :empty="!notes?.length"
        :empty-text="searching ? t('controller.notes.noResults') : t('controller.notes.empty')"
        @retry="emit('filter', projectId, search)"
      >
        <div class="ui-card overflow-hidden rounded-xl border border-border bg-card">
          <button
            v-for="note in notes ?? []"
            :key="note.id"
            class="block w-full px-3 py-2.5 text-left border-b border-border/60 last:border-b-0 hover:bg-accent/50 transition-colors cursor-pointer"
            @click="emit('open', note)"
          >
            <span class="flex items-baseline gap-2">
              <span class="min-w-0 flex-1 truncate text-sm font-medium">
                {{ noteDisplayTitle({ title: note.title, content: note.preview }) || t('controller.notes.untitled') }}
              </span>
              <span class="shrink-0 text-2xs text-muted-foreground">{{ relativeAge(note.updated_at) }}</span>
            </span>
            <span v-if="previewOf(note)" class="mt-0.5 block line-clamp-2 text-xs text-muted-foreground">
              {{ previewOf(note) }}
            </span>
            <span
              v-if="note.project_id && projectNames.get(note.project_id)"
              class="mt-1.5 inline-block rounded-full border border-border bg-secondary px-1.5 py-px text-2xs text-muted-foreground"
            >
              {{ projectNames.get(note.project_id) }}
            </span>
          </button>
        </div>
      </ListState>
    </main>

    <FabButton
      :label="t('controller.notes.add')"
      @click="emit('new')"
    />
  </div>
</template>
