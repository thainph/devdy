<script setup lang="ts">
// Header of the thread pane, two rows: the title on top (click → inline rename;
// wraps up to 3 lines), then `#channel · workspace` with, on the right, the
// thread's project + its "Sessions"
// menu (linked sessions, New session from this thread — LinkedSessionsMenu,
// disabled without a project), both bordered xs
// controls, then the icon-only thread actions (label in tooltip + aria-label) —
// whole-thread "Show original" toggle (primary while on), Refresh (spinner +
// disabled while a job runs), Open in Slack and the ⋯ menu (Copy ID ·
// Re-translate — disabled
// while a job runs · Delete). "+ Todo" creates a todo from the thread (title,
// project and link prefilled). The host confirms deletes and shows the toasts.
//
// Narrow pane: the meta line truncates, then the actions wrap under it.
import { computed } from 'vue'
import ListPaneButtons from '@/components/listDetail/ListPaneButtons.vue'
import { useI18n } from 'vue-i18n'
import { ExternalLink, Languages, PencilLine, RefreshCcw, RotateCw } from 'lucide-vue-next'
import { Button, DropdownItem } from '@/components/ui'
import InlineRenameInput from '@/components/InlineRenameInput.vue'
import ProjectSelectPure from '@/components/ProjectSelectPure.vue'
import { formatFullDate } from '@/lib/slackThreadUtils'
import { canTranslateThread, isBusy } from '@/lib/slackTypes'
import type { SlackThreadRunLink, SlackThreadSummary } from '@/stores/slackThreads'
import LinkedSessionsMenu from '@/components/sessions/LinkedSessionsMenu.vue'
import DetailActionsMenu from '@/components/sessions/DetailActionsMenu.vue'
import type { SessionLink } from '@/lib/sessionLinks'
import type { ProjectOption } from '@/lib/projectOptions'
import { providerOf } from '@/lib/providerOf'

const props = withDefaults(defineProps<{
  thread: SlackThreadSummary
  /** Sessions linked to the thread. */
  links: SlackThreadRunLink[]
  renaming: boolean
  showOriginal: boolean
  refreshing: boolean
  /** Copy ID just fired: its icon becomes a tick. */
  copiedId: boolean
  /** Pre-computed project options; absent = no project picker shown. */
  projectOptions?: ProjectOption[]
  /** The title renames inline on click. */
  canRename?: boolean
  /** ⋯ offers Delete. */
  canDelete?: boolean
  /** The Sessions menu (linked sessions, New session) is shown. */
  showSessions?: boolean
  /** ⋯ offers Translate again. */
  canRetranslate?: boolean
  /** "Translate this thread" shows while messages have no translation. */
  canTranslate?: boolean
}>(), { canTranslate: false, canRename: true, canDelete: true, showSessions: true, canRetranslate: true })

const emit = defineEmits<{
  startRename: []
  commitRename: [title: string]
  cancelRename: []
  toggleOriginal: []
  refresh: []
  retranslate: []
  translateThread: []
  openInSlack: []
  setProject: [projectId: string | null]
  openRun: [link: SessionLink]
  unlinkRun: [link: SessionLink]
  newSession: []
  copyId: []
  delete: []
}>()

const { t } = useI18n()

const busy = computed(() => props.refreshing || isBusy(props.thread.fetchStatus))
const showTranslate = computed(() => props.canTranslate && !props.refreshing && canTranslateThread(props.thread))
const isDiscord = computed(() => providerOf(props.thread) === 'discord')

const meta = computed(() => {
  const th = props.thread
  const channel = th.channel ? `#${th.channel}` : th.channelId ? `#${th.channelId}` : ''
  return [isDiscord.value ? 'Discord' : '', channel, th.workspace ?? th.workspaceDomain ?? ''].filter(Boolean).join(' · ')
})

const metaTitle = computed(() =>
  props.thread.fetchedAt
    ? t('slackThread.header.fetchedAt', { date: formatFullDate(props.thread.fetchedAt) })
    : t(isDiscord.value ? 'slackThread.header.notFetchedDiscord' : 'slackThread.header.notFetched'),
)
</script>

<template>
  <!-- Two rows, so a long title can wrap instead of being cut: the title on
       top (up to 3 lines), the meta line and the actions under it. -->
  <div class="shrink-0 border-b border-border/60 px-5 pb-2 pt-2.5">
    <div class="flex items-start gap-3">
      <ListPaneButtons mode="show" />
      <div class="min-w-0 flex-1">
        <div class="flex min-w-0 items-center gap-1.5">
          <InlineRenameInput
            v-if="renaming"
            class="w-full text-title font-bold leading-snug"
            :value="thread.title"
            :placeholder="t('slackThread.header.renamePlaceholder')"
            @commit="emit('commitRename', $event)"
            @cancel="emit('cancelRename')"
          />
          <template v-else>
            <h1
              class="min-w-0 line-clamp-3 break-words rounded px-0.5 -mx-0.5 text-title font-bold leading-snug"
              :class="canRename && 'cursor-text transition-colors hover:bg-accent/50'"
              :title="canRename ? `${thread.title}\n${t('slackThread.header.renameHint')}` : thread.title"
              @click="canRename && emit('startRename')"
            >
              {{ thread.title || t('slackThread.untitled') }}
            </h1>
            <span
              v-if="thread.titleCustom"
              class="shrink-0 text-subtle-foreground"
              :title="t('slackThread.header.renamedHint')"
              :aria-label="t('slackThread.header.renamedHint')"
            >
              <PencilLine class="h-3.5 w-3.5" :stroke-width="1.75" />
            </span>
          </template>
        </div>
      </div>
    </div>
    <div class="mt-1.5 flex flex-wrap items-center gap-x-3 gap-y-1.5">
      <p v-if="meta" class="min-w-0 flex-1 basis-40 truncate text-xs text-muted-foreground" :title="metaTitle">{{ meta }}</p>
      <Button
        v-if="showTranslate"
        variant="outline"
        size="sm"
        class="shrink-0"
        :title="t('slackThread.header.translateHint', { n: thread.untranslatedCount })"
        @click="emit('translateThread')"
      >
        <Languages class="h-3.5 w-3.5" :stroke-width="1.75" />
        {{ t('slackThread.header.translate') }}
      </Button>
      <div class="ml-auto flex min-w-0 flex-wrap items-center justify-end gap-1.5">
        <!-- The thread's project and its sessions: linking depends on the project. -->
        <div v-if="projectOptions !== undefined" class="w-[11rem] min-w-[5.5rem] shrink">
          <ProjectSelectPure
            :model-value="thread.projectId"
            :options="projectOptions"
            variant="outline"
            size="sm"
            @update:model-value="emit('setProject', $event)"
          />
        </div>
        <LinkedSessionsMenu
          v-if="showSessions"
          class="shrink-0"
          :links="links"
          :new-session-label="t('slackThread.links.newSession')"
          :new-session-hint="thread.projectId ? t('slackThread.links.newSessionHint') : t('slackThread.links.needProject')"
          :can-new-session="!!thread.projectId"
          @open-run="emit('openRun', $event)"
          @unlink-run="emit('unlinkRun', $event)"
          @new-session="emit('newSession')"
        />
        <slot name="add-todo" />
        <div class="mx-0.5 h-4 w-px shrink-0 bg-border" aria-hidden="true" />
        <Button
          :variant="showOriginal ? 'primary' : 'outline'"
          size="icon"
          class="shrink-0"
          :aria-pressed="showOriginal"
          :title="t('slackThread.header.showOriginal')"
          :aria-label="t('slackThread.header.showOriginal')"
          @click="emit('toggleOriginal')"
        >
          <Languages class="h-3.5 w-3.5" :stroke-width="1.75" />
        </Button>
        <Button
          variant="outline"
          size="icon"
          class="shrink-0"
          :disabled="busy"
          :title="t('slackThread.header.refresh')"
          :aria-label="t('slackThread.header.refresh')"
          @click="emit('refresh')"
        >
          <RotateCw class="h-3.5 w-3.5" :class="{ 'animate-spin': busy }" :stroke-width="1.75" />
        </Button>
        <Button
          v-if="thread.threadUrl"
          variant="outline"
          size="icon"
          class="shrink-0"
          :title="isDiscord ? t('slackThread.header.openInDiscord') : t('slackThread.header.openInSlack')"
          :aria-label="isDiscord ? t('slackThread.header.openInDiscord') : t('slackThread.header.openInSlack')"
          @click="emit('openInSlack')"
        >
          <ExternalLink class="h-3.5 w-3.5" :stroke-width="1.75" />
        </Button>
        <DetailActionsMenu
          :copied-id="copiedId"
          :show-delete="canDelete"
          @copy-id="emit('copyId')"
          @delete="emit('delete')"
        >
          <DropdownItem
            v-if="canRetranslate"
            :disabled="busy"
            :title="t('slackThread.header.retranslateHint')"
            @click="emit('retranslate')"
          >
            <RefreshCcw class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('slackThread.header.retranslate') }}
          </DropdownItem>
        </DetailActionsMenu>
      </div>
    </div>
  </div>
</template>
