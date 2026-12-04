<script setup lang="ts">
// "✨ Suggest" of the web "+ Todo" dialog: the desktop's FocusAiSuggestButton
// over the Host's `focus_ai_suggest` (useWebFocusAi) — the AI reads the source
// and fills title, deadline (only one quoted from the source), priority and
// estimate into the form; nothing is saved until "Add todo". Cancellable.
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import FocusAiSuggestButtonView from '@/components/focus/FocusAiSuggestButtonView.vue'
import { useToast } from '@/composables/useToast'
import { applySuggestion, type TodoDraft } from '@/lib/focus'
import { useWebFocusAi } from './useWebFocusAi'

const draft = defineModel<TodoDraft>({ required: true })

const { t } = useI18n()
const { toast } = useToast()
const ai = useWebFocusAi()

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
    ai.fail(e)
  }
}
</script>

<template>
  <FocusAiSuggestButtonView
    v-if="ai.enabled.value"
    :has-source="!!draft.sourceUrl"
    :running="running"
    :reason="reason"
    @suggest="suggest"
    @cancel="ai.cancel(key)"
  />
</template>
