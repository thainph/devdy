<script setup lang="ts">
// "✨ Suggest" of the "+ Todo" form (spec §3.1 step 4, §3.6a): the AI reads the
// source and proposes title, deadline (only one quoted from the source),
// priority and estimate — filled into the form; nothing is saved until the user
// presses Add. Cancellable while it runs.
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { useToast } from '@/composables/useToast'
import FocusAiSuggestButtonView from './FocusAiSuggestButtonView.vue'
import { useFocusAiStore } from '@/stores/focusAi'
import { applySuggestion, type TodoDraft } from '@/lib/focus'
import { useFocusAiActions } from './useFocusAiActions'

const draft = defineModel<TodoDraft>({ required: true })

const { t } = useI18n()
const { toast } = useToast()
const ai = useFocusAiStore()
const { fail } = useFocusAiActions()

const key = computed(() => `suggest:${draft.value.sourceUrl.trim()}`)
const running = computed(() => ai.isRunning(key.value))
const reason = ref('')

async function suggest() {
  const url = draft.value.sourceUrl.trim()
  if (!url) return
  try {
    const s = await ai.suggest(url, draft.value.projectId || null, draft.value.text.trim() || null)
    // The user may have typed meanwhile: apply onto the current draft.
    draft.value = applySuggestion(draft.value, s)
    reason.value = s.reason
    toast.success(s.reason ? t('focus.ai.suggestedWhy', { reason: s.reason }) : t('focus.ai.suggested'))
  } catch (e) {
    fail(e)
  }
}
</script>

<template>
  <FocusAiSuggestButtonView
    :has-source="!!draft.sourceUrl"
    :running="running"
    :reason="reason"
    @suggest="suggest"
    @cancel="ai.cancel(key)"
  />
</template>
