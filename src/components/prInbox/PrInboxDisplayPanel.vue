<script setup lang="ts">
// Display sections of the PR inbox's settings modal (InboxOptionsButton holds
// the button and the modal), bound to the desktop store: the sections
// themselves are PrInboxDisplaySections (shared with the Remote Control web
// pane); this adds the background check interval (a backend setting) and the
// entries that open another dialog.
import { onMounted } from 'vue'
import { useI18n } from 'vue-i18n'
import { useToast } from '@/composables/useToast'
import { usePrInboxStore, type PrPromptKind } from '@/stores/prInbox'
import PrInboxDisplaySections from './PrInboxDisplaySections.vue'

const props = defineProps<{
  /** Shuts the settings modal (before an entry opens another dialog). */
  close: () => void
}>()

const emit = defineEmits<{ 'manage-bots': []; 'edit-prompt': [kind: PrPromptKind] }>()

const { t } = useI18n()
const store = usePrInboxStore()
const { toast } = useToast()

// Read on open (the panel mounts then): the poller interval is a backend
// setting another window may change.
onMounted(() => { void store.loadPollMinutes() })

async function setPoll(minutes: number) {
  try {
    await store.setPollMinutes(minutes)
  } catch (e) {
    toast.error(t('prInbox.poll.saveFailed', { error: String(e) }))
  }
}

function manageBots() {
  props.close()
  emit('manage-bots')
}

function editPrompt(kind: PrPromptKind) {
  props.close()
  emit('edit-prompt', kind)
}
</script>

<template>
  <PrInboxDisplaySections
    :group-by="store.groupBy"
    :density="store.density"
    :poll-minutes="store.pollMinutes"
    :hide-reviewed-elsewhere="store.hideReviewedElsewhere"
    :hide-bots="store.hideBots"
    :bot-login-count="store.botLogins.length"
    @set-group-by="store.setGroupBy"
    @set-density="store.setDensity"
    @set-poll="setPoll"
    @set-hide-reviewed-elsewhere="store.setHideReviewedElsewhere"
    @set-hide-bots="store.setHideBots"
    @manage-bots="manageBots"
    @edit-prompt="editPrompt"
  />
</template>
