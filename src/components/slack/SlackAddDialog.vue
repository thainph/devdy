<script setup lang="ts">
// The desktop's "+ Add thread" dialog: SlackAddDialogView over the Slack
// threads and projects stores. Each time it opens it asks whether any Slack
// token is set up (no token: the view warns).
import { computed, ref, watch } from 'vue'
import SlackAddDialogView from './SlackAddDialogView.vue'
import { useSlackThreadsStore, type AddSlackThreadResult } from '@/stores/slackThreads'
import { useProjectsStore } from '@/stores/projects'
import { projectOptions } from '@/lib/projectOptions'

const props = defineProps<{
  open: boolean
  /** Project preselected when the dialog opens. */
  defaultProjectId: string | null
}>()

const emit = defineEmits<{
  close: []
  added: [result: AddSlackThreadResult]
  openMcp: []
}>()

const store = useSlackThreadsStore()
const projects = useProjectsStore()
const options = computed(() => projectOptions(projects.projects))

const noToken = ref(false)
watch(
  () => props.open,
  async (open) => {
    if (!open) return
    noToken.value = false
    try {
      noToken.value = (await store.tokenStatus()).state === 'none'
    } catch {
      /* command unavailable: no warning */
    }
  },
  { immediate: true },
)
</script>

<template>
  <SlackAddDialogView
    :open="open"
    :default-project-id="defaultProjectId"
    :project-options="options"
    :no-token="noToken"
    :add="(url, projectId) => store.add(url, projectId)"
    @close="emit('close')"
    @added="emit('added', $event)"
    @open-mcp="emit('openMcp')"
  />
</template>
