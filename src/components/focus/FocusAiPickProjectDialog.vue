<script setup lang="ts">
// "Pick a project" before 🚀 Start with AI on a todo that has none: the session
// runs in a project's folder, and the todo is filed under the one picked.
// Store-free, shared by the desktop (FocusAiDialogs) and the Remote Control
// web Todos pane: the projects come in as `options`.
import { ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Button, Modal } from '@/components/ui'
import ProjectSelectPure from '@/components/ProjectSelectPure.vue'
import type { ProjectOption } from '@/lib/projectOptions'

const props = defineProps<{ open: boolean; options: ProjectOption[] }>()
const emit = defineEmits<{ close: []; confirm: [projectId: string] }>()

const { t } = useI18n()

const picked = ref<string | null>(null)
watch(
  () => props.open,
  () => (picked.value = null),
)

function confirm() {
  if (picked.value) emit('confirm', picked.value)
}
</script>

<template>
  <Modal :open="open" :title="t('focus.ai.pickProjectTitle')" size="sm" @close="emit('close')">
    <div class="space-y-3 p-4">
      <p class="text-xs text-muted-foreground">{{ t('focus.ai.pickProjectHint') }}</p>
      <ProjectSelectPure v-model="picked" :options="options" variant="default" size="sm" />
    </div>
    <template #footer>
      <Button variant="ghost" @click="emit('close')">{{ t('common.cancel') }}</Button>
      <Button :disabled="!picked" @click="confirm">{{ t('focus.ai.start') }}</Button>
    </template>
  </Modal>
</template>
