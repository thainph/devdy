<script setup lang="ts">
// Display settings of the GitHub Mentions settings modal (MentionOptionsMenu),
// bound to the desktop store: the sections themselves are
// MentionDisplaySections (shared with the Remote Control web pane); this adds
// the backend settings (lookback days, AI sorting) and the muted list.
import { onMounted } from 'vue'
import { useI18n } from 'vue-i18n'
import { useToast } from '@/composables/useToast'
import { useGithubMentionsStore } from '@/stores/githubMentions'
import type { MentionMute } from '@/lib/githubMentions'
import MentionDisplaySections from './MentionDisplaySections.vue'

/** The parent closes the modal, then opens the prompt editor. */
const emit = defineEmits<{ 'edit-prompt': [] }>()

const { t } = useI18n()
const { toast } = useToast()
const store = useGithubMentionsStore()

function setLookback(days: number) {
  if (days === store.lookbackDays) return
  store.setLookbackDays(days).catch(e => toast.error(String(e)))
}

// Mounted each time the modal opens.
onMounted(() => { void store.loadMutes() })

function toggleAiTriage() {
  store.setAiTriage(!store.aiTriage).catch(e => toast.error(String(e)))
}

function unmute(m: MentionMute) {
  store.unmute(m)
    .then(() => toast.success(t('githubMentions.muted.unmuted', { name: m.label })))
    .catch(e => toast.error(String(e)))
}
</script>

<template>
  <MentionDisplaySections
    :group-by="store.groupBy"
    :lookback-days="store.lookbackDays"
    :ai-triage="store.aiTriage"
    :mutes="store.mutes"
    @set-group-by="store.setGroupBy"
    @set-lookback="setLookback"
    @toggle-ai-triage="toggleAiTriage"
    @edit-prompt="emit('edit-prompt')"
    @unmute="unmute"
  />
</template>
