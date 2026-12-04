<script setup lang="ts">
// Editor for a configurable session prompt (the PR review prompts, the GitHub
// Mentions "Check with AI" prompt) on the desktop: PromptConfigEditor over the
// app settings' prompt library (Settings → Prompt Templates), re-read on open.
import { computed } from 'vue'
import { useAppSettingsStore } from '@/stores/appSettings'
import { parseSavedPrompts } from '@/lib/savedPrompts'
import PromptConfigEditor, { type PromptConfig } from '@/components/PromptConfigEditor.vue'

export type { PromptConfig }

defineProps<{
  open: boolean
  title: string
  hint: string
  load: () => Promise<PromptConfig>
  saveText: (prompt: string) => Promise<void>
  saveId: (savedPromptId: string | null) => Promise<void>
}>()
const emit = defineEmits<{ close: [] }>()

const appSettings = useAppSettingsStore()
const savedPrompts = computed(() => parseSavedPrompts(appSettings.settings?.saved_prompts))
</script>

<template>
  <PromptConfigEditor
    :open="open"
    :title="title"
    :hint="hint"
    :load="load"
    :save-text="saveText"
    :save-id="saveId"
    :saved-prompts="savedPrompts"
    :refresh="appSettings.refresh"
    @close="emit('close')"
  />
</template>
