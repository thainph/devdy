<script setup lang="ts">
// The desktop's new todo / note form: ItemCreatePaneView over the todos /
// notes / projects stores. The source session's name is looked up in its
// project's runs; saving goes through the stores (a `captured` link when the
// capture came from a session).
import { computed, onMounted, ref, watch } from 'vue'
import ItemCreatePaneView, { type ItemCreateInput } from './ItemCreatePaneView.vue'
import { useTodosStore } from '@/stores/todos'
import { useNotesStore } from '@/stores/notes'
import { useProjectsStore } from '@/stores/projects'
import type { RunRecord } from '@/stores/runs'
import { useQuickCapture } from '@/composables/useQuickCapture'
import { useSessionText } from '@/composables/useSessionText'
import { projectOptions } from '@/lib/projectOptions'
import { invoke } from '@/lib/tauri'

defineProps<{ kind: 'note' | 'todo' }>()

const emit = defineEmits<{
  /** `id`: the created item (null if the store couldn't return it); `keepGoing`: the form stays. */
  saved: [id: string | null, keepGoing: boolean]
  /** Cancel / Esc. */
  dismiss: []
}>()

const todos = useTodosStore()
const notes = useNotesStore()
const projects = useProjectsStore()
const { runLabel } = useSessionText()
const { contextProjectId, runId } = useQuickCapture()

const options = computed(() => projectOptions(projects.projects))

/** The name of the session the capture came from (looked up in its project's runs). */
const runName = ref<string | null>(null)
watch(
  [runId, contextProjectId],
  async ([id, project]) => {
    runName.value = null
    if (!id || !project) return
    try {
      const run = (await invoke<RunRecord[]>('list_runs', { projectId: project })).find((r) => r.id === id)
      if (run && runId.value === id) {
        runName.value = runLabel({ title: run.title, runType: run.run_type, refNumber: run.ref_number })
      }
    } catch {
      /* the chip falls back to "Untitled session" */
    }
  },
  { immediate: true },
)

async function save(input: ItemCreateInput): Promise<string | null> {
  if (input.kind === 'todo') {
    const { kind: _kind, text, projectId, runId: from, ...extra } = input
    return (await todos.add(text, projectId, from, extra))?.id ?? null
  }
  return (await notes.add(input.title, input.content, input.projectId, input.runId))?.id ?? null
}

const view = ref<InstanceType<typeof ItemCreatePaneView> | null>(null)

onMounted(() => {
  void projects.fetchProjects()
})

defineExpose({
  submit: () => view.value?.submit(),
  canSubmit: computed(() => !!view.value?.canSubmit),
  saving: computed(() => !!view.value?.saving),
  focus: () => view.value?.focus(),
})
</script>

<template>
  <ItemCreatePaneView
    ref="view"
    :kind="kind"
    :project-options="options"
    :run-name="runName"
    :save="save"
    @saved="(id, keepGoing) => emit('saved', id, keepGoing)"
    @dismiss="emit('dismiss')"
  />
</template>
