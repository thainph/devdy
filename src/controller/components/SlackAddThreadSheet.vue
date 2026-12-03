<script setup lang="ts">
/**
 * "+" on the Slack tab (P23): add a thread by its Slack link, as the desktop's
 * Add dialog does, into the header's project. The link is checked on the
 * phone first (same rules as the desktop); the Host stays the authority.
 */
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Loader2 } from 'lucide-vue-next'
import { Button } from '@/components/ui'
import { checkThreadLink } from '@/lib/slackThreadUtils'
import ControllerSheet from './ControllerSheet.vue'
import type { SlackStore } from '../slackStore'

const props = defineProps<{
  slack: SlackStore
  /** The project the new thread joins; null = none. */
  projectId: string | null
  projectName: string | null
}>()

const emit = defineEmits<{
  close: []
  /** The thread is in the list (new or already there). */
  added: [id: string]
}>()

const { t } = useI18n()

const link = ref('')
const check = computed(() => (link.value.trim() ? checkThreadLink(link.value) : null))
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
  <ControllerSheet :title="t('controller.slack.add.title')" @close="emit('close')">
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
          :placeholder="t('controller.slack.add.placeholder')"
          class="ui-field h-11 w-full rounded-lg border border-border bg-background px-3 text-sm text-foreground focus:outline-none focus:ring-2 focus:ring-primary"
          autofocus
          @keydown.enter="submit"
        >
      </label>
      <p v-if="check === 'invalid_link' || check === 'dm_unsupported'" class="text-xs text-destructive" role="alert">
        {{ t(`controller.slack.errors.${check}`) }}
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
