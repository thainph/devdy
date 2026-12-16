<script setup lang="ts">
// The desktop's "+ Add thread" dialog: SlackAddDialogView over the Slack
// threads and projects stores. Each time it opens it asks whether Slack/Discord
// tokens are set up (no token for the detected provider: the view warns).
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { invoke } from '@/lib/tauri'
import SlackAddDialogView from './SlackAddDialogView.vue'
import { useSlackThreadsStore, type AddSlackThreadResult } from '@/stores/slackThreads'
import { useProjectsStore } from '@/stores/projects'
import { projectOptions } from '@/lib/projectOptions'
import { createRequestGuard } from '@/lib/requestGuard'

const props = defineProps<{
  open: boolean
  /** Project preselected when the dialog opens. */
  defaultProjectId: string | null
}>()

const emit = defineEmits<{
  close: []
  added: [result: AddSlackThreadResult]
  openSlackSettings: []
  openDiscordSettings: []
}>()

const store = useSlackThreadsStore()
const projects = useProjectsStore()
const options = computed(() => projectOptions(projects.projects))

const noToken = ref(false)
const noDiscordToken = ref(false)
// Reopening or closing drops the replies of the previous check.
const guard = createRequestGuard()
onBeforeUnmount(guard.dispose)
watch(
  () => props.open,
  (open) => {
    guard.cancel()
    noToken.value = false
    noDiscordToken.value = false
    if (!open) return
    const isCurrent = guard.begin()
    // A failed check means no warning: the add itself reports a missing token.
    store.tokenStatus().then((s) => { if (isCurrent()) noToken.value = s.state === 'none' }, () => {})
    invoke<{ hasToken: boolean }>('get_discord_bot_status')
      .then((s) => { if (isCurrent()) noDiscordToken.value = !s.hasToken }, () => {})
  },
  { immediate: true },
)
</script>

<template>
  <SlackAddDialogView
    :open="open"
    :default-project-id="defaultProjectId"
    :project-options="options"
    accept-discord
    can-open-slack-settings
    can-open-discord-settings
    :no-token="noToken"
    :no-discord-token="noDiscordToken"
    :add="(url, projectId) => store.add(url, projectId)"
    @close="emit('close')"
    @added="emit('added', $event)"
    @open-slack-settings="emit('openSlackSettings')"
    @open-discord-settings="emit('openDiscordSettings')"
  />
</template>
