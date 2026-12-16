<script setup lang="ts">
// "+ Add thread": paste a Slack or Discord thread link (+ optional project).
// The link is checked client-side first for an early hint; the backend's error
// code is the authority and shows inline. Without a token for the detected
// provider the dialog warns (and offers to open the relevant settings) but
// still lets the thread be added.
//
// Store-free (the desktop's SlackAddDialog and the Remote Control web Slack
// pane): the projects, the token warnings and the add itself come through props.
import { computed, nextTick, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { MessageSquare, Slack } from 'lucide-vue-next'
import { Banner, Button, Input, Modal } from '@/components/ui'
import ProjectSelectPure from '@/components/ProjectSelectPure.vue'
import { checkAddLink, missingTokenProvider } from '@/lib/slackThreadUtils'
import { errorCode } from '@/lib/slackTypes'
import type { AddSlackThreadResult } from '@/stores/slackThreads'
import type { ProjectOption } from '@/lib/projectOptions'
import { usePlatform } from '@/lib/platform'
import { useSlackText } from './useSlackText'

const props = withDefaults(
  defineProps<{
    open: boolean
    /** Project preselected when the dialog opens. */
    defaultProjectId: string | null
    /** The project picker's projects. */
    projectOptions: ProjectOption[]
    /** No Slack token is set up: warn. */
    noToken?: boolean
    /** No Discord bot token is set up: warn for Discord links. */
    noDiscordToken?: boolean
    /** Add the thread; rejects with `"<code>: <detail>"` (or plain text) on a refusal. */
    add: (url: string, projectId: string | null) => Promise<AddSlackThreadResult>
    /** The Slack warning offers "Open Slack settings" (desktop only). */
    canOpenSlackSettings?: boolean
    /** The Discord warning offers "Open Discord settings" (desktop only). */
    canOpenDiscordSettings?: boolean
    /** Accept Discord links too. Off by default: the web takes them only from a Host that does. */
    acceptDiscord?: boolean
  }>(),
  { canOpenSlackSettings: false, canOpenDiscordSettings: false, acceptDiscord: false },
)

const emit = defineEmits<{
  close: []
  added: [result: AddSlackThreadResult]
  openSlackSettings: []
  openDiscordSettings: []
}>()

const { t } = useI18n()
const { errorText } = useSlackText()
const { isRemote } = usePlatform()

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

/** Early, client-side check; null while the field is empty. */
const linkCheck = computed(() => (url.value.trim() ? checkAddLink(url.value, props.acceptDiscord) : null))
const provider = computed(() => linkCheck.value?.provider ?? null)

function linkErrorText(code: string | null, detail?: string): string {
  if (code === 'invalid_link' && props.acceptDiscord) return t('slackThread.add.invalidLinkAny')
  return errorText(code, detail, provider.value ?? 'slack')
}

const clientError = computed(() =>
  linkCheck.value && linkCheck.value.check !== 'ok' ? linkErrorText(linkCheck.value.check) : null,
)
const canSubmit = computed(() => linkCheck.value?.check === 'ok' && !submitting.value)
const missingToken = computed(() => missingTokenProvider(provider.value, props))

const urlHint = computed(() => {
  if (!props.acceptDiscord || provider.value === 'slack') return t('slackThread.add.urlHint')
  return t(provider.value === 'discord' ? 'slackThread.add.urlHintDiscord' : 'slackThread.add.urlHintAny')
})

async function submit() {
  if (!canSubmit.value) return
  submitting.value = true
  serverError.value = null
  try {
    const res = await props.add(url.value.trim(), projectId.value)
    emit('added', res)
  } catch (e) {
    const { code, detail } = errorCode(e)
    serverError.value = linkErrorText(code, detail)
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
  <Modal :open="open" :title="t(acceptDiscord ? 'slackThread.add.titleAny' : 'slackThread.add.title')" size="md" @close="emit('close')">
    <div ref="formEl" class="space-y-3 px-4 py-4" @keydown="onKeydown">
      <div class="space-y-1">
        <label class="text-xs font-medium text-foreground">{{ t('slackThread.add.urlLabel') }}</label>
        <Input v-model="url" :placeholder="t(acceptDiscord ? 'slackThread.add.urlPlaceholderAny' : 'slackThread.add.urlPlaceholder')" spellcheck="false" />
        <p v-if="clientError || serverError" class="text-meta text-destructive">
          {{ serverError ?? clientError }}
        </p>
        <p v-else class="text-meta text-muted-foreground">{{ urlHint }}</p>
      </div>

      <div class="space-y-1">
        <label class="text-xs font-medium text-foreground">{{ t('slackThread.add.project') }}</label>
        <ProjectSelectPure v-model="projectId" :options="projectOptions" variant="default" />
      </div>

      <Banner v-if="missingToken === 'slack'" tone="warning" class="text-xs">
        <div class="space-y-1.5">
          <p>{{ t(isRemote ? 'slackThread.add.noTokenRemote' : 'slackThread.add.noToken') }}</p>
          <Button v-if="canOpenSlackSettings" variant="outline" size="xs" @click="emit('openSlackSettings')">
            <Slack class="h-3 w-3" :stroke-width="1.75" />
            {{ t('slackThread.banner.openSlackSettings') }}
          </Button>
        </div>
      </Banner>

      <Banner v-if="missingToken === 'discord'" tone="warning" class="text-xs">
        <div class="space-y-1.5">
          <p>{{ t(isRemote ? 'slackThread.add.noDiscordTokenRemote' : 'slackThread.add.noDiscordToken') }}</p>
          <Button v-if="canOpenDiscordSettings" variant="outline" size="xs" @click="emit('openDiscordSettings')">
            <MessageSquare class="h-3 w-3" :stroke-width="1.75" />
            {{ t('slackThread.banner.openDiscordSettings') }}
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
