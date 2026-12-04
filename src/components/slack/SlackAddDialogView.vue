<script setup lang="ts">
// "+ Add thread": paste a Slack thread link (+ optional project). The link is
// checked client-side first (spec §4) for an early hint; the backend's error
// code is the authority and shows inline. Without any Slack token the dialog
// warns (and links to the MCP settings, where there are) but still lets the
// thread be added.
//
// Store-free (the desktop's SlackAddDialog and the Remote Control web Slack
// pane): the projects, the token warning and the add itself come through props.
import { computed, nextTick, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Server } from 'lucide-vue-next'
import { Banner, Button, Input, Modal } from '@/components/ui'
import ProjectSelectPure from '@/components/ProjectSelectPure.vue'
import { checkThreadLink } from '@/lib/slackThreadUtils'
import { errorCode } from '@/lib/slackTypes'
import type { AddSlackThreadResult } from '@/stores/slackThreads'
import type { ProjectOption } from '@/lib/projectOptions'
import { useSlackText } from './useSlackText'

const props = withDefaults(
  defineProps<{
    open: boolean
    /** Project preselected when the dialog opens. */
    defaultProjectId: string | null
    /** The project picker's projects. */
    projectOptions: ProjectOption[]
    /** No Slack token is set up: warn (the thread can still be added). */
    noToken: boolean
    /** Add the thread; rejects with `"<code>: <detail>"` (or plain text) on a refusal. */
    add: (url: string, projectId: string | null) => Promise<AddSlackThreadResult>
    /** The warning offers "Open MCP settings". */
    canOpenMcp?: boolean
  }>(),
  { canOpenMcp: true },
)

const emit = defineEmits<{
  close: []
  added: [result: AddSlackThreadResult]
  openMcp: []
}>()

const { t } = useI18n()
const { errorText } = useSlackText()

const url = ref('')
const projectId = ref<string | null>(null)
const submitting = ref(false)
const serverError = ref<string | null>(null)
const formEl = ref<HTMLElement | null>(null)

watch(
  () => props.open,
  async (open) => {
    if (!open) return
    url.value = ''
    projectId.value = props.defaultProjectId
    serverError.value = null
    submitting.value = false
    await nextTick()
    formEl.value?.querySelector('input')?.focus()
  },
  { immediate: true },
)

watch(url, () => {
  serverError.value = null
})

/** Early, client-side hint; empty input shows nothing. */
const linkCheck = computed(() => (url.value.trim() ? checkThreadLink(url.value) : null))
const clientError = computed(() =>
  linkCheck.value && linkCheck.value !== 'ok' ? errorText(linkCheck.value) : null,
)
const canSubmit = computed(() => linkCheck.value === 'ok' && !submitting.value)

async function submit() {
  if (!canSubmit.value) return
  submitting.value = true
  serverError.value = null
  try {
    const res = await props.add(url.value.trim(), projectId.value)
    emit('added', res)
  } catch (e) {
    const { code, detail } = errorCode(e)
    serverError.value = errorText(code, detail)
  } finally {
    submitting.value = false
  }
}

// Enter in the link field submits (the project picker keeps Enter for itself).
function onKeydown(e: KeyboardEvent) {
  if (e.isComposing || e.keyCode === 229) return
  if (e.key === 'Enter' && (e.target as HTMLElement | null)?.tagName === 'INPUT') {
    e.preventDefault()
    void submit()
  }
}
</script>

<template>
  <Modal :open="open" :title="t('slackThread.add.title')" size="md" @close="emit('close')">
    <div ref="formEl" class="space-y-3 px-4 py-4" @keydown="onKeydown">
      <div class="space-y-1">
        <label class="text-xs font-medium text-foreground">{{ t('slackThread.add.urlLabel') }}</label>
        <Input v-model="url" :placeholder="t('slackThread.add.urlPlaceholder')" spellcheck="false" />
        <p v-if="clientError || serverError" class="text-meta text-destructive">
          {{ serverError ?? clientError }}
        </p>
        <p v-else class="text-meta text-muted-foreground">{{ t('slackThread.add.urlHint') }}</p>
      </div>

      <div class="space-y-1">
        <label class="text-xs font-medium text-foreground">{{ t('slackThread.add.project') }}</label>
        <ProjectSelectPure v-model="projectId" :options="projectOptions" variant="default" />
      </div>

      <Banner v-if="noToken" tone="warning" class="text-xs">
        <div class="space-y-1.5">
          <p>{{ t('slackThread.add.noToken') }}</p>
          <Button v-if="canOpenMcp" variant="outline" size="xs" @click="emit('openMcp')">
            <Server class="h-3 w-3" :stroke-width="1.75" />
            {{ t('slackThread.banner.openMcp') }}
          </Button>
        </div>
      </Banner>
    </div>

    <template #footer>
      <Button variant="ghost" size="sm" @click="emit('close')">{{ t('common.cancel') }}</Button>
      <Button size="sm" :disabled="!canSubmit" @click="submit">{{ t('slackThread.add.submit') }}</Button>
    </template>
  </Modal>
</template>
