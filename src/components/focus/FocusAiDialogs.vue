<script setup lang="ts">
// Dialogs of the board's AI actions (useFocusAiActions), mounted once by
// FocusView: pick a project before "Start with AI" on a todo that has none.
import { computed } from 'vue'
import FocusAiPickProjectDialog from './FocusAiPickProjectDialog.vue'
import { useProjectsStore } from '@/stores/projects'
import { projectOptions } from '@/lib/projectOptions'
import { useFocusAiActions } from './useFocusAiActions'

const projects = useProjectsStore()
const { pickProjectFor, startInProject } = useFocusAiActions()
const options = computed(() => projectOptions(projects.projects))

function close() {
  pickProjectFor.value = null
}
function confirm(projectId: string) {
  if (pickProjectFor.value) void startInProject(pickProjectFor.value, projectId)
}
</script>

<template>
  <FocusAiPickProjectDialog :open="!!pickProjectFor" :options="options" @close="close" @confirm="confirm" />
</template>
