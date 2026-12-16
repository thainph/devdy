<script setup lang="ts">
/**
 * "+" on the Slack tab (P23): add a thread by its Slack link, as the desktop's
 * Add dialog does, into the header's project. The link is checked on the
 * phone first (same rules as the desktop); the Host stays the authority. A
 * Host with `discord_threads` takes Discord links too.
 */
import { computed, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Loader2 } from 'lucide-vue-next'
import { Button } from '@/components/ui'
import { checkAddLink } from '@/lib/slackThreadUtils'
import ControllerSheet from './ControllerSheet.vue'
import type { SlackStore } from '../slackStore'

const props = defineProps<{
  slack: SlackStore
  /** The project the new thread joins; null = none. */
  projectId: string | null
  projectName: string | null
  /** Discord links are accepted (host feature `discord_threads`). */
  acceptDiscord?: boolean
}>()

const emit = defineEmits<{
  close: []
  /** The thread is in the list (new or already there). */
  added: [id: string]
}>()

const { t } = useI18n()

const link = ref('')
const checked = computed(() => (link.value.trim() ? checkAddLink(link.value, props.acceptDiscord) : null))
const check = computed(() => checked.value?.check ?? null)
const checkError = computed(() => {
  if (check.value !== 'invalid_link' && check.value !== 'dm_unsupported') return null
  if (check.value === 'invalid_link' && props.acceptDiscord) return t('controller.slack.discord.add.invalidLink')
  return t(`controller.slack.${checked.value?.provider === 'discord' ? 'discord.' : ''}errors.${check.value}`)
})

const noDiscordToken = ref(false)
onMounted(async () => {
  if (props.acceptDiscord) noDiscordToken.value = (await props.slack.tokens()).discord === false
})
const busy = computed(() => !!props.slack.state.busy.add)

function newMsgId(): string {
  return typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID()
    : `slack-add-${Date.now()}-${Math.random().toString(36).slice(2)}`
}
// One id per link, so a re-send after a lost ack adds once.
let msgId = newMsgId()
watch(link, () => {
  msgId = newMsgId()
})

async function submit(): Promise<void> {
  if (check.value !== 'ok' || busy.value) return
  const id = await props.slack.add(link.value.trim(), props.projectId, msgId)
  if (id) emit('added', id)
}
</script>

<template>
  <ControllerSheet :title="t(acceptDiscord ? 'controller.slack.discord.add.title' : 'controller.slack.add.title')" @close="emit('close')">
    <div class="grid gap-2 px-4 pb-2">
      <label class="grid gap-1 text-xs text-muted-foreground">
        {{ t('controller.slack.add.label') }}
        <input
          v-model="link"
          type="url"
          inputmode="url"
          autocapitalize="off"
          autocomplete="off"
          spellcheck="false"
          :placeholder="t(acceptDiscord ? 'controller.slack.discord.add.placeholder' : 'controller.slack.add.placeholder')"
          class="ui-field h-11 w-full rounded-lg border border-border bg-background px-3 text-sm text-foreground focus:outline-none focus:ring-2 focus:ring-primary"
          autofocus
          @keydown.enter="submit"
        >
      </label>
      <p v-if="checkError" class="text-xs text-destructive" role="alert">{{ checkError }}</p>
      <p v-if="noDiscordToken && checked?.provider === 'discord'" class="text-xs text-warning" role="status">
        {{ t('controller.slack.discord.add.noToken') }}
      </p>
      <p class="text-xs text-muted-foreground">
        {{ t('controller.slack.add.hint') }}<template v-if="projectName"> · {{ projectName }}</template>
      </p>
      <p v-if="slack.state.error" class="text-xs text-destructive" role="alert">{{ slack.state.error }}</p>
      <Button class="mt-1 h-12 w-full gap-2" :disabled="check !== 'ok' || busy" @click="submit">
        <Loader2 v-if="busy" class="h-4 w-4 animate-spin" :stroke-width="2" />
        {{ t('controller.slack.add.submit') }}
      </Button>
    </div>
  </ControllerSheet>
</template>
