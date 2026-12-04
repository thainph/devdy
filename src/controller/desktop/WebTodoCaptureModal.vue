<script setup lang="ts">
// "+ Todo" dialog of the web inbox panes' card menu: the desktop's
// TodoCaptureModal (same title, fields and footer) over the controller's
// dataStore (`todo_add`) instead of the Focus store. The form is prefilled
// from the PR / mention; nothing is saved until "Add todo" (⌘/Ctrl+Enter).
// "✨ Suggest" asks the Host's AI (WebAiSuggestButton, host feature `focus_ai`).
import { computed, nextTick, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { FolderOpen } from 'lucide-vue-next'
import { AppSelect, Button, Modal, Textarea } from '@/components/ui'
import TodoMetaFields from '@/components/focus/TodoMetaFields.vue'
import { useToast } from '@/composables/useToast'
import { draftToInput, emptyTodoDraft, type TodoDraft, type TodoPrefill } from '@/lib/focus'
import { projectOptions } from '@/lib/projectOptions'
import { createRetryMsgId } from '@/lib/remoteDesktop/retryMsgId'
import { useControllerSession } from '../session'
import WebAiSuggestButton from './WebAiSuggestButton.vue'

const props = defineProps<{ open: boolean; prefill?: TodoPrefill | null }>()
const emit = defineEmits<{ close: []; added: [id: string | null] }>()

const { t } = useI18n()
const { toast } = useToast()
const session = useControllerSession()

const draft = ref<TodoDraft>(emptyTodoDraft())
const saving = ref(false)
const textRef = ref<InstanceType<typeof Textarea> | null>(null)

const input = computed(() => draftToInput(draft.value))

function newMsgId(): string {
  return typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID()
    : `${Date.now()}-${Math.random().toString(36).slice(2)}`
}
/** The `client_msg_id`, as the web Todos pane sends it: the same id for a
 * retry of the same content (a save whose ack was lost is not added twice), a
 * new one once it changed (an older Host, without `linked_sessions`, ignores it). */
const msgId = createRetryMsgId(newMsgId)

const NO_PROJECT = ''
const options = computed(() => [
  { value: NO_PROJECT, label: t('item.noProject') },
  ...projectOptions(session.runStore.state.projectList),
])

watch(
  () => props.open,
  (open) => {
    if (!open) return
    const p = props.prefill ?? {}
    draft.value = emptyTodoDraft({
      text: p.text ?? '',
      projectId: p.projectId ?? '',
      sourceUrl: p.sourceUrl ?? '',
      dueDate: p.dueDate ?? '',
    })
    void nextTick(() => (textRef.value?.$el as HTMLElement | undefined)?.focus())
  },
  { immediate: true },
)

async function submit() {
  const args = input.value
  if (!args || saving.value) return
  saving.value = true
  try {
    const { ok, itemId } = await session.dataStore.addTodo({ ...args, clientMsgId: msgId.idFor(args) })
    if (ok) {
      msgId.done()
      toast.success(t('focus.toast.added'))
      emit('added', itemId)
      emit('close')
    } else {
      toast.error(session.dataStore.state.error ?? t('controller.data.errors.failed'))
    }
  } finally {
    saving.value = false
  }
}

function onKeydown(e: KeyboardEvent) {
  if (e.key === 'Enter' && (e.metaKey || e.ctrlKey) && !e.isComposing) {
    e.preventDefault()
    void submit()
  }
}
</script>

<template>
  <Modal :open="open" :title="t('focus.capture.title')" size="md" :dismiss-on-overlay="false" @close="emit('close')">
    <div class="space-y-2.5 p-4" @keydown="onKeydown">
      <Textarea
        ref="textRef"
        v-model="draft.text"
        class="min-h-[4.5rem] w-full"
        :placeholder="t('focus.capture.textPlaceholder')"
      />
      <div class="space-y-1">
        <label class="block text-meta font-medium text-muted-foreground">{{ t('focus.capture.project') }}</label>
        <AppSelect
          :model-value="draft.projectId || NO_PROJECT"
          variant="default"
          size="sm"
          :options="options"
          :placeholder="t('item.noProject')"
          @update:model-value="(v: string) => (draft = { ...draft, projectId: v || '' })"
        >
          <template #leading>
            <FolderOpen class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
          </template>
        </AppSelect>
      </div>
      <TodoMetaFields v-model="draft">
        <template #suggest>
          <WebAiSuggestButton v-model="draft" />
        </template>
      </TodoMetaFields>
    </div>
    <template #footer>
      <span class="mr-auto text-meta text-subtle-foreground">⌘/Ctrl + Enter</span>
      <Button variant="ghost" @click="emit('close')">{{ t('common.cancel') }}</Button>
      <Button :disabled="!input || saving" @click="submit">{{ t('focus.capture.save') }}</Button>
    </template>
  </Modal>
</template>
