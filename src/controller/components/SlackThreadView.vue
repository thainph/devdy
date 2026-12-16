<script setup lang="ts">
/**
 * One Slack thread, full screen on the phone (P23): messages as Slack shows
 * them (grouped by sender, day separators, the red "New" divider), a reply box
 * in the composer's one-button style (Return is a newline on a touch
 * keyboard), and the thread actions of the desktop window behind ⋯ — start a
 * session from the thread, rename (Devdy only), copy the ID, open in Slack,
 * assign a project, translate again. A Discord thread is read-only: a line
 * saying so takes the reply box's place.
 */
import { computed, nextTick, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  ArrowUp,
  ChevronLeft,
  Copy,
  ExternalLink,
  FolderKanban,
  Languages,
  Loader2,
  MessageSquarePlus,
  MoreHorizontal,
  Pencil,
  Play,
  RefreshCw,
} from 'lucide-vue-next'
import { Button } from '@/components/ui'
import {
  buildSlackThreadRows,
  isOpenableSlackUrl,
  relativeDay,
  slackMrkdwnContext,
} from '@/lib/remoteSlackThread'
import { canTranslateThread, type SlackFetchStatus } from '@/lib/slackTypes'
import ControllerErrorBanner from './ControllerErrorBanner.vue'
import ControllerHeader from './ControllerHeader.vue'
import ControllerSheet from './ControllerSheet.vue'
import GlobalToast from './GlobalToast.vue'
import HeaderButton from './HeaderButton.vue'
import ListState from './ListState.vue'
import ProjectPickerSheet from './ProjectPickerSheet.vue'
import SlackMessageItem from './SlackMessageItem.vue'
import { useViewportShellStyle } from '../composables/useViewport'
import type { ProjectInfo } from '../protocol'
import type { SlackStore } from '../slackStore'

const props = defineProps<{
  slack: SlackStore
  projects: ProjectInfo[]
  recentProjects: string[]
  /** The header scope, the session project when the thread has none. */
  scopeProjectId: string | null
  /** The Host takes the thread actions beyond reply (`slack_actions`): start a
   * session, rename, set project, translate again. An older Host refuses them. */
  canAct: boolean
  /** The Host translates single threads (host feature `slack_accounts`). */
  canTranslate?: boolean
}>()

const emit = defineEmits<{
  back: []
  /** A session started from the thread: open it. */
  'open-run': [runId: string]
}>()

const { t, te, locale } = useI18n()
const shellStyle = useViewportShellStyle()

const state = computed(() => props.slack.state)
const detail = computed(() => state.value.detail)
const id = computed(() => state.value.detailId)
const busy = computed(() => !!(id.value && state.value.busy[id.value]))
/** Known from the list before the detail arrives, so the reply box never flashes. */
const isDiscord = computed(() => props.slack.providerOfThread(id.value) === 'discord')
/** Why a Discord thread could not be fetched (e.g. no bot token on the desktop). */
const discordFetchError = computed(() => {
  const d = detail.value
  if (!d || !isDiscord.value || d.fetch_status !== 'error') return null
  if (d.fetch_error_code === 'rate_limited') return t('controller.slack.discord.fetchRateLimited')
  const key = `controller.slack.discord.errors.${d.fetch_error_code ?? ''}`
  return t(d.fetch_error_code && te(key) ? key : 'controller.slack.discord.errors.discord_error')
})
const notice = ref<string | null>(null)

function newMsgId(): string {
  return typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID()
    : `slack-${Date.now()}-${Math.random().toString(36).slice(2)}`
}

// ── Messages ─────────────────────────────────────────────────────────────────

const ctx = computed(() =>
  detail.value ? slackMrkdwnContext(detail.value) : { users: {}, channels: {}, workspaceDomain: null },
)
const rows = computed(() => (detail.value ? buildSlackThreadRows(detail.value.messages, detail.value.new_count) : []))
const projectName = (pid: string | null) => (pid && props.projects.find((p) => p.id === pid)?.name) || null

const subtitle = computed(() => {
  const d = detail.value
  if (!d) return ''
  const people = d.participant_count || new Set(d.messages.map((m) => m.user_id ?? m.author_name)).size
  return [
    isDiscord.value ? 'Discord' : null,
    d.channel ? `#${d.channel.replace(/^#/, '')}` : null,
    d.workspace,
    people > 0 ? t('controller.slack.people', { count: people }) : null,
  ]
    .filter(Boolean)
    .join(' · ')
})

function dayLabel(ymd: string): string {
  const rel = relativeDay(ymd)
  if (rel) return t(`controller.slack.${rel}`)
  const [y, m, d] = ymd.split('-').map(Number)
  if (!y) return ''
  return new Date(y, m - 1, d).toLocaleDateString(locale.value, { weekday: 'short', day: 'numeric', month: 'short' })
}

// Open on the "New" divider when there is one, else at the newest message;
// after a reply, at the newest message once the re-read thread is in.
const scrollEl = ref<HTMLElement | null>(null)
let scrollOnNextDetail = true
watch(id, () => {
  scrollOnNextDetail = true
})
watch(
  detail,
  (d) => {
    if (!d || !scrollOnNextDetail) return
    scrollOnNextDetail = false
    void nextTick(() => {
      const el = scrollEl.value
      if (!el) return
      const divider = el.querySelector<HTMLElement>('[data-new-divider]')
      if (divider) el.scrollTop = Math.max(0, divider.offsetTop - 8)
      else el.scrollTop = el.scrollHeight
    })
  },
  { immediate: true },
)

// ── Reply ────────────────────────────────────────────────────────────────────

const replyText = ref('')
const replyEl = ref<HTMLTextAreaElement | null>(null)
let draftMsgId = newMsgId()
watch(replyText, (now, before) => {
  // A different message is a new draft.
  if (now.trim() !== before.trim()) draftMsgId = newMsgId()
  void nextTick(autoGrow)
})

function autoGrow(): void {
  const el = replyEl.value
  if (!el) return
  el.style.height = 'auto'
  const max = 5 * 20 + 22
  el.style.height = `${Math.min(el.scrollHeight, max)}px`
  el.style.overflowY = el.scrollHeight > max ? 'auto' : 'hidden'
}

async function sendReply(): Promise<void> {
  const text = replyText.value.trim()
  const threadId = id.value
  if (!text || !threadId || busy.value) return
  const accepted = await props.slack.reply(threadId, text, draftMsgId)
  if (!accepted) return
  if (replyText.value.trim() === text) replyText.value = ''
  scrollOnNextDetail = true
  props.slack.reloadIfOpen(threadId)
}

// On a touch keyboard Return inserts a newline and only the button sends;
// with a hardware keyboard Enter sends and Shift+Enter adds a newline.
const isTouchDevice =
  typeof window !== 'undefined' && !!window.matchMedia?.('(pointer: coarse), (hover: none)').matches

function onReplyKeydown(e: KeyboardEvent): void {
  if (e.key !== 'Enter' || e.shiftKey || e.isComposing || isTouchDevice) return
  e.preventDefault()
  void sendReply()
}

// ── Thread actions ───────────────────────────────────────────────────────────

type Sheet = null | 'menu' | 'rename' | 'project' | 'start' | 'start-project'
const sheet = ref<Sheet>(null)

function refresh(): void {
  if (id.value) props.slack.refresh(id.value)
}

async function copyId(): Promise<void> {
  sheet.value = null
  const value = id.value
  if (!value) return
  try {
    await navigator.clipboard.writeText(value)
    notice.value = t('controller.slack.copied')
  } catch {
    notice.value = t('controller.slack.copyFailed')
  }
}

function openInSlack(): void {
  sheet.value = null
  const url = detail.value?.thread_url ?? null
  if (isOpenableSlackUrl(url)) window.open(url, '_blank', 'noopener,noreferrer')
}

const showTranslate = computed(() => {
  const d = detail.value
  return !!d && props.canAct && !!props.canTranslate && canTranslateThread({
    untranslatedCount: d.untranslated_count,
    fetchStatus: d.fetch_status as SlackFetchStatus,
  })
})
async function translateThread(): Promise<void> {
  sheet.value = null
  if (id.value && (await props.slack.translateThread(id.value)).ok) notice.value = t('controller.slack.translating')
}

async function retranslate(): Promise<void> {
  sheet.value = null
  if (id.value && (await props.slack.retranslate(id.value))) notice.value = t('controller.slack.retranslating')
}

const renameValue = ref('')
function openRename(): void {
  renameValue.value = detail.value?.title ?? ''
  sheet.value = 'rename'
}
async function saveRename(): Promise<void> {
  const title = renameValue.value.trim()
  if (!title || !id.value) return
  if (await props.slack.rename(id.value, title)) {
    sheet.value = null
    notice.value = t('controller.slack.renamed')
  }
}

async function pickProject(projectId: string | null): Promise<void> {
  sheet.value = null
  if (projectId && id.value && (await props.slack.setProject(id.value, projectId))) {
    notice.value = t('controller.slack.projectSet')
  }
}

// Start a session: project (thread's, else the scope, else the most recent)
// and an editable request; the thread reference is added by the Host.
const startProject = ref<string | null>(null)
const startPrompt = ref('')
let startMsgId = newMsgId()
const startBusy = computed(() => !!(id.value && state.value.busy[`start:${id.value}`]))
function openStart(): void {
  startProject.value = detail.value?.project_id ?? props.scopeProjectId ?? props.recentProjects[0] ?? null
  startPrompt.value = t(isDiscord.value ? 'controller.slack.discord.defaultPrompt' : 'controller.slack.start.defaultPrompt')
  startMsgId = newMsgId()
  sheet.value = 'start'
}
watch([startProject, startPrompt], () => {
  startMsgId = newMsgId()
})
async function submitStart(): Promise<void> {
  const threadId = id.value
  if (!threadId || !startProject.value || startBusy.value) return
  const runId = await props.slack.startSession(threadId, startProject.value, startPrompt.value.trim(), startMsgId)
  if (!runId) return
  sheet.value = null
  emit('open-run', runId)
}

const menuRow =
  'flex min-h-12 w-full cursor-pointer items-center gap-3 border-b border-border/60 px-4 text-left text-sm font-medium last:border-b-0 active:bg-muted/60'
const fieldLabel = 'grid gap-1 text-xs text-muted-foreground'
</script>

<template>
  <div class="app-shell relative flex min-h-0 flex-col bg-background text-foreground" :style="shellStyle">
    <ControllerHeader :title="detail?.title ?? ''">
      <template #leading>
        <HeaderButton class="-ml-1.5" :label="t('controller.slack.back')" @click="emit('back')">
          <ChevronLeft class="h-5 w-5" :stroke-width="2" />
        </HeaderButton>
      </template>
      <template #title>
        <div class="min-w-0 flex-1 leading-tight">
          <h1 class="truncate text-[15px] font-semibold">{{ detail?.title ?? '' }}</h1>
          <p v-if="subtitle" class="truncate text-[11.5px] text-muted-foreground">{{ subtitle }}</p>
        </div>
      </template>
      <HeaderButton
        :label="t('controller.slack.refresh')"
        :disabled="!detail || busy || state.detailRefreshing"
        @click="refresh"
      >
        <RefreshCw class="h-4 w-4" :class="state.detailRefreshing && 'animate-spin'" :stroke-width="2" />
      </HeaderButton>
      <HeaderButton :label="t('controller.slack.menu.open')" :disabled="!detail" @click="sheet = 'menu'">
        <MoreHorizontal class="h-5 w-5" :stroke-width="2" />
      </HeaderButton>
    </ControllerHeader>

    <ControllerErrorBanner v-if="state.error" :message="state.error" @dismiss="slack.clearError()" />
    <p v-if="discordFetchError" class="shrink-0 border-b border-border px-4 py-2 text-xs text-destructive" role="status">
      {{ discordFetchError }}
    </p>

    <div class="relative flex-1 min-h-0">
    <main ref="scrollEl" class="h-full overflow-auto pb-2">
      <ListState
        :failed="detail === null && state.detailFailed"
        :loading="detail === null"
        :empty="!!detail && !detail.messages.length"
        :empty-text="t('controller.slack.noMessages')"
        @retry="id && slack.get(id)"
      >
        <template v-for="row in rows" :key="row.key">
          <div
            v-if="row.kind === 'day'"
            class="flex items-center gap-2 px-3.5 py-2 text-[11.5px] font-semibold text-muted-foreground before:h-px before:flex-1 before:bg-border after:h-px after:flex-1 after:bg-border"
          >
            {{ dayLabel(row.ymd) }}
          </div>
          <div
            v-else-if="row.kind === 'new'"
            data-new-divider
            class="flex items-center gap-2 px-3.5 py-1 text-[11.5px] font-bold text-destructive after:h-px after:flex-1 after:bg-destructive/60"
          >
            {{ t('controller.slack.newDivider') }}
          </div>
          <SlackMessageItem
            v-else
            :message="row.message"
            :continued="row.continued"
            :mine="!!detail?.self_user_id && row.message.user_id === detail.self_user_id"
            :ctx="ctx"
            :provider="isDiscord ? 'discord' : 'slack'"
          />
        </template>
      </ListState>
    </main>
    <GlobalToast :notice="notice" @clear="notice = null" />
    </div>

    <p
      v-if="isDiscord"
      class="shrink-0 border-t border-border px-4 pt-3 pb-[max(0.75rem,env(safe-area-inset-bottom))] text-center text-xs text-muted-foreground"
    >
      {{ t('controller.slack.discord.replyUnsupported') }}
    </p>
    <!-- Reply: the composer's one-button field. -->
    <div v-else class="shrink-0 px-2 pt-1.5 pb-[max(0.5rem,env(safe-area-inset-bottom))]">
      <div
        class="ui-field flex items-end gap-1 rounded-2xl border border-input-border bg-background pr-0.5 transition-colors focus-within:ring-1 focus-within:ring-ring"
      >
        <textarea
          ref="replyEl"
          v-model="replyText"
          rows="1"
          class="block min-w-0 flex-1 resize-none bg-transparent py-[11px] pl-3.5 pr-1 text-sm leading-5 placeholder:text-muted-foreground focus:outline-none"
          :placeholder="t('controller.slack.replyPlaceholder')"
          :aria-label="t('controller.slack.replyPlaceholder')"
          :disabled="!detail"
          @keydown="onReplyKeydown"
        />
        <Button
          size="icon"
          class="mb-px h-11 w-11 shrink-0 rounded-full"
          :disabled="!replyText.trim() || !detail || busy"
          :title="t('controller.slack.sendReply')"
          :aria-label="t('controller.slack.sendReply')"
          @pointerdown.prevent
          @click="sendReply"
        >
          <Loader2 v-if="busy" class="h-5 w-5 animate-spin" :stroke-width="2" />
          <ArrowUp v-else class="h-5 w-5" :stroke-width="2.25" />
        </Button>
      </div>
    </div>

    <!-- ⋯ : the desktop window's thread actions. -->
    <ControllerSheet v-if="sheet === 'menu' && detail" :title="t('controller.slack.menu.title')" @close="sheet = null">
      <div class="mx-3 mb-1 ui-card overflow-hidden rounded-xl border border-border bg-card">
        <button v-if="canAct" type="button" :class="menuRow" @click="openStart">
          <MessageSquarePlus class="h-5 w-5 shrink-0 text-muted-foreground" :stroke-width="2" />
          {{ t('controller.slack.menu.startSession') }}
        </button>
        <button v-if="canAct" type="button" :class="menuRow" @click="openRename">
          <Pencil class="h-5 w-5 shrink-0 text-muted-foreground" :stroke-width="2" />
          {{ t('controller.slack.menu.rename') }}
        </button>
        <button type="button" :class="menuRow" @click="copyId">
          <Copy class="h-5 w-5 shrink-0 text-muted-foreground" :stroke-width="2" />
          {{ t('controller.slack.menu.copyId') }}
        </button>
        <button v-if="isOpenableSlackUrl(detail.thread_url)" type="button" :class="menuRow" @click="openInSlack">
          <ExternalLink class="h-5 w-5 shrink-0 text-muted-foreground" :stroke-width="2" />
          {{ t(isDiscord ? 'controller.slack.discord.openIn' : 'controller.slack.menu.openInSlack') }}
        </button>
        <button v-if="canAct" type="button" :class="menuRow" @click="sheet = 'project'">
          <FolderKanban class="h-5 w-5 shrink-0 text-muted-foreground" :stroke-width="2" />
          <span class="min-w-0 truncate">
            {{
              projectName(detail.project_id)
                ? t('controller.slack.menu.setProjectWith', { name: projectName(detail.project_id) })
                : t('controller.slack.menu.setProject')
            }}
          </span>
        </button>
        <button v-if="showTranslate" type="button" :class="menuRow" @click="translateThread">
          <Languages class="h-5 w-5 shrink-0 text-muted-foreground" :stroke-width="2" />
          {{ t('controller.slack.menu.translate') }}
        </button>
        <button v-if="canAct" type="button" :class="menuRow" @click="retranslate">
          <Languages class="h-5 w-5 shrink-0 text-muted-foreground" :stroke-width="2" />
          {{ t('controller.slack.menu.retranslate') }}
        </button>
      </div>
    </ControllerSheet>

    <ControllerSheet v-if="sheet === 'rename'" :title="t('controller.slack.rename.title')" @close="sheet = null">
      <div class="grid gap-2 px-4 pb-2">
        <input
          v-model="renameValue"
          maxlength="200"
          :placeholder="t('controller.slack.rename.placeholder')"
          class="ui-field h-11 w-full rounded-lg border border-border bg-background px-3 text-sm focus:outline-none focus:ring-2 focus:ring-primary"
          autofocus
          @keydown.enter="saveRename"
        >
        <p class="text-xs text-muted-foreground">{{ t(isDiscord ? 'controller.slack.discord.renameHint' : 'controller.slack.rename.hint') }}</p>
        <div class="grid grid-cols-2 gap-2 pt-1">
          <Button variant="outline" class="h-11 w-full" @click="sheet = null">{{ t('controller.slack.rename.cancel') }}</Button>
          <Button class="h-11 w-full" :disabled="!renameValue.trim() || busy" @click="saveRename">
            {{ t('controller.slack.rename.save') }}
          </Button>
        </div>
      </div>
    </ControllerSheet>

    <ProjectPickerSheet
      v-if="sheet === 'project' || sheet === 'start-project'"
      :projects="projects"
      :selected="sheet === 'project' ? (detail?.project_id ?? null) : startProject"
      :allow-all="false"
      :recent="recentProjects"
      own-back
      @pick="(pid) => (sheet === 'project' ? pickProject(pid) : ((startProject = pid), (sheet = 'start')))"
      @close="sheet = sheet === 'start-project' ? 'start' : null"
    />

    <ControllerSheet v-if="sheet === 'start' && detail" :title="t('controller.slack.start.title')" @close="sheet = null">
      <div class="grid gap-3 px-4 pb-2">
        <div :class="fieldLabel">
          <span>{{ t('controller.slack.start.project') }}</span>
          <button
            type="button"
            class="ui-field flex h-11 w-full cursor-pointer items-center rounded-lg border border-border bg-background px-3 text-left text-sm text-foreground"
            @click="sheet = 'start-project'"
          >
            <span class="min-w-0 flex-1 truncate" :class="!startProject && 'text-muted-foreground'">
              {{ projectName(startProject) ?? t('controller.slack.start.pickProject') }}
            </span>
          </button>
        </div>
        <label :class="fieldLabel">
          {{ t('controller.slack.start.prompt') }}
          <textarea
            v-model="startPrompt"
            rows="4"
            class="ui-field w-full resize-none rounded-lg border border-border bg-background px-3 py-2 text-sm text-foreground focus:outline-none focus:ring-2 focus:ring-primary"
          />
        </label>
        <p class="text-xs text-muted-foreground">
          {{ t('controller.slack.start.context', { count: detail.messages.length }) }}
        </p>
        <Button class="h-12 w-full gap-2" :disabled="!startProject || startBusy" @click="submitStart">
          <Loader2 v-if="startBusy" class="h-4 w-4 animate-spin" :stroke-width="2" />
          <Play v-else class="h-4 w-4" :stroke-width="2" />
          {{ t('controller.slack.start.submit') }}
        </Button>
      </div>
    </ControllerSheet>
  </div>
</template>
