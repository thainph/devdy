<script setup lang="ts">
// Manage extra GitHub logins the PR inbox treats as bots (on top of GitHub's
// own bot flag) — for service accounts that are plain "User"s on GitHub.
// Stored in localStorage via the prInbox store; the dialog is BotLoginsModal.
import { usePrInboxStore } from '@/stores/prInbox'
import BotLoginsModal from './BotLoginsModal.vue'

defineProps<{ open: boolean }>()
const emit = defineEmits<{ close: [] }>()

const store = usePrInboxStore()
</script>

<template>
  <BotLoginsModal
    :open="open"
    :logins="store.botLogins"
    @close="emit('close')"
    @add="store.addBotLogin"
    @remove="store.removeBotLogin"
  />
</template>
