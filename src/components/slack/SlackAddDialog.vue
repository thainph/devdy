<script setup lang="ts">
// The desktop's "+ Add thread" dialog: SlackAddDialogView over the Slack
// threads and projects stores. Each time it opens it asks whether Slack/Discord
// tokens are set up (no token for the detected provider: the view warns).
import { computed, ref, watch } from 'vue'
import { invoke } from '@/lib/tauri'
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
  openDiscordSettings: []
}>()

const store = useSlackThreadsStore()
const projects = useProjectsStore()
const options = computed(() => projectOptions(projects.projects))

const noSlackToken = ref(false)
const noDiscordToken = ref(false)
watch(
  () => props.open,
  async (open) => {
    if (!open) return
    noSlackToken.value = false
    noDiscordToken.value = false
    try {
      noSlackToken.value = (await store.tokenStatus()).state === 'none'
    } catch {
      /* command unavailable: no warning */
    }
    try {
      const status = await invoke<{ hasToken: boolean }>('get_discord_bot_status')
      noDiscordToken.value = !status.hasToken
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
    :no-slack-token="noSlackToken"
    :no-discord-token="noDiscordToken"
    :add="(url, projectId) => store.add(url, projectId)"
    @close="emit('close')"
    @added="emit('added', $event)"
    @open-mcp="emit('openMcp')"
    @open-discord-settings="emit('openDiscordSettings')"
  />
</template>
