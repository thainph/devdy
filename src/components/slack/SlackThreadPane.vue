<script setup lang="ts">
// Right pane of the Slack threads window: header, status banners, then the
// thread itself — the parent message, an "N replies" divider, the replies
// (Slack-style grouping of consecutive messages), and a "New" divider before the
// replies that arrived since the thread was last seen. A legacy snapshot that
// has no fetched messages yet renders its old markdown + files instead.
//
// A thread opens scrolled to its newest message. Refetches keep the scroll
// position; when the reader is at the bottom, new messages scroll into view.
// The image lightbox lives here (it steps through every image of the thread).
// The reply composer (Vietnamese → English, then post) sits under the thread.
import { computed, nextTick, onActivated, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { usePlatform } from '@/lib/platform'
import { useMarkdown } from '@/lib/markdown'
import type { MrkdwnContext } from '@/lib/slackMrkdwn'
import { groupMessages } from '@/lib/slackThreadUtils'
import { isBusy, retryJob } from '@/lib/slackTypes'
import type {
  SlackFile,
  SlackThreadProgress,
  SlackThreadRunLink,
  SlackThreadView,
} from '@/stores/slackThreads'
import { Button } from '@/components/ui'
import SlackThreadHeader from './SlackThreadHeader.vue'
import SlackThreadBanner from './SlackThreadBanner.vue'
import SlackMessage from './SlackMessage.vue'
import SlackMessageFiles from './SlackMessageFiles.vue'
import SlackImageLightbox from './SlackImageLightbox.vue'
import SlackReplyComposer from './SlackReplyComposer.vue'
import { useToast } from '@/composables/useToast'
import type { SessionLink } from '@/lib/sessionLinks'
import type { ProjectOption } from '@/lib/projectOptions'
import { providerOf } from '@/lib/providerOf'

const props = withDefaults(defineProps<{
  view: SlackThreadView
  /** Sessions linked to the thread (header chips). */
  links: SlackThreadRunLink[]
  progress: SlackThreadProgress | null
  /** Window-wide "Show original" toggle. */
  showOriginal: boolean
  /** New-message count when the thread was opened (before it was marked seen). */
  newCount: number
  renaming: boolean
  refreshing: boolean
  /** Copy ID just fired (header ⋯ menu tick). */
  copiedId: boolean
  /** Pre-computed project options for the header picker; absent = no picker. */
  projectOptions?: ProjectOption[]
  /** Customer-marking interface; null = no customer management on this platform. */
  customerMgr?: {
    isCustomer(teamId: string, userId: string): boolean
    mark(teamId: string, userId: string, projectId: string | null): Promise<void>
    unmark(teamId: string, userId: string): Promise<void>
  } | null
  /** Post a reply to this thread; rejects with the error on failure. */
  onSend?: (threadId: string, text: string) => Promise<unknown>
  /** Translate text; absent = no auto-translate. */
  onTranslate?: (text: string) => Promise<string>
  /** Header capabilities (SlackThreadHeader). */
  canRename?: boolean
  canDelete?: boolean
  showSessions?: boolean
  canRetranslate?: boolean
  /** The header offers "Translate this thread" while messages have no translation. */
  canTranslate?: boolean
  /** The error banner of a Slack thread offers "Open Slack settings". */
  canOpenSlackSettings?: boolean
  /** The error banner of a Discord thread offers "Open Discord settings". */
  canOpenDiscordSettings?: boolean
}>(), { canRename: true, canDelete: true, showSessions: true, canRetranslate: true, canTranslate: false, canOpenSlackSettings: false, canOpenDiscordSettings: false })

const emit = defineEmits<{
  startRename: []
  commitRename: [title: string]
  cancelRename: []
  toggleOriginal: []
  refresh: []
  retranslate: []
  openInSlack: []
  translateThread: []
  openSlackSettings: []
  openDiscordSettings: []
  setProject: [projectId: string | null]
  openRun: [link: SessionLink]
  unlinkRun: [link: SessionLink]
  newSession: []
  copyId: []
  delete: []
}>()

const { t } = useI18n()
const { toast } = useToast()
const platform = usePlatform()
const { renderText, loadMarkdown } = useMarkdown()
loadMarkdown()

const provider = computed(() => providerOf(props.view))
const isDiscord = computed(() => provider.value === 'discord')

/** The error banner's Retry. */
function retry() {
  if (retryJob(props.view, props.canTranslate) === 'translateThread') emit('translateThread')
  else emit('refresh')
}

const scroller = ref<HTMLElement | null>(null)

const ctx = computed<MrkdwnContext>(() => ({
  users: props.view.users,
  channels: props.view.channels,
  workspaceDomain: props.view.workspaceDomain,
}))

const rows = computed(() => groupMessages(props.view.messages))
const replyCount = computed(() => rows.value.filter((r) => !r.isParent).length)
const translating = computed(() => props.view.fetchStatus === 'translating')

/** Index (in rows) of the first new reply, or -1. */
const firstNewIndex = computed(() => {
  if (props.newCount <= 0 || props.newCount > replyCount.value) return -1
  return rows.value.length - props.newCount
})

// ── Window (like RunView's history pages) ─────────────────────────────────────
// A long thread renders only its newest rows; scrolling near the top renders an
// earlier page, keeping the reading position. `shown` counts rows from the end
// and grows with arrivals, so a new message never pushes a rendered row out.

const PAGE_INITIAL = 100
const PAGE_STEP = 100

const shown = ref(PAGE_INITIAL)
const windowStart = computed(() => Math.max(0, rows.value.length - shown.value))
const visibleRows = computed(() => rows.value.slice(windowStart.value))

function resetWindow() {
  // Keep the "New" divider (and one row of context above it) in view.
  shown.value = Math.max(PAGE_INITIAL, props.newCount + 2)
}
resetWindow()

// ── Customers (badge on their messages) ───────────────────────────────────────────────

/** Whether the sender is a marked customer; null when it cannot be marked. */
function customerOf(userId: string | null, botId: string | null): boolean | null {
  const mgr = props.customerMgr
  const team = props.view.teamId
  if (!mgr || !team || !userId || botId || props.view.users[userId]?.isBot) return null
  return mgr.isCustomer(team, userId)
}

async function toggleCustomer(userId: string | null) {
  const mgr = props.customerMgr
  const team = props.view.teamId
  if (!mgr || !team || !userId) return
  const name = props.view.users[userId]?.displayName ?? userId
  try {
    if (mgr.isCustomer(team, userId)) {
      await mgr.unmark(team, userId)
      toast.success(t('slackThread.customer.unmarked', { name }))
    } else {
      await mgr.mark(team, userId, props.view.projectId)
      toast.success(t('slackThread.customer.marked', { name }))
    }
  } catch (e) {
    toast.error(String(e))
  }
}

const filesById = computed(() => new Map(props.view.files.map((f) => [f.id, f])))

function filesOf(fileIds: string[]): SlackFile[] {
  return fileIds.map((id) => filesById.value.get(id)).filter((f): f is SlackFile => !!f)
}

// ── Per-message original / translation override (resets per thread) ─────────

const flipped = ref<Set<string>>(new Set())

function toggleMessage(ts: string) {
  const next = new Set(flipped.value)
  if (next.has(ts)) next.delete(ts)
  else next.add(ts)
  flipped.value = next
}

function showOriginalFor(ts: string): boolean {
  return props.showOriginal !== flipped.value.has(ts)
}

// ── Legacy snapshot ─────────────────────────────────────────────────────────

const showLegacy = computed(() => props.view.legacy && props.view.messages.length === 0)
const legacyFiles = computed(() => props.view.files.filter((f) => f.slackFileId === null))

/** The old markdown with bundled-file links re-pointed at the stored files. */
const legacyHtml = computed(() => {
  let md = props.view.legacyContent ?? ''
  for (const f of legacyFiles.value) {
    if (!f.filePath) continue
    const url = platform.resolveFileSrc?.(f.filePath)
    if (!url) continue
    for (const ref of new Set([f.name, `./${f.name}`, encodeURI(f.name)])) {
      md = md.split(`](${ref})`).join(`](${url})`)
    }
  }
  return renderText(md)
})

function onLegacyClick(e: MouseEvent) {
  const anchor = (e.target as HTMLElement).closest('a') as HTMLAnchorElement | null
  if (!anchor) return
  e.preventDefault()
  const href = anchor.getAttribute('href') ?? ''
  const file = legacyFiles.value.find((f) => {
    if (!f.filePath) return false
    const url = platform.resolveFileSrc?.(f.filePath)
    return url && url === href
  })
  if (file?.filePath) {
    platform.openPath?.(file.filePath).catch(() => {
      /* opener unavailable */
    })
  } else if (/^(https?:|mailto:)/i.test(href)) {
    platform.openExternal(href)
  }
}

// ── Lightbox ────────────────────────────────────────────────────────────────

const images = computed(() => {
  const ordered: SlackFile[] = []
  const seen = new Set<string>()
  const push = (f: SlackFile | undefined) => {
    if (f && f.isImage && f.filePath && !seen.has(f.id)) {
      seen.add(f.id)
      ordered.push(f)
    }
  }
  for (const m of props.view.messages) m.fileIds.forEach((id) => push(filesById.value.get(id)))
  props.view.files.forEach(push)
  return ordered
})
const lightboxId = ref<string | null>(null)

// ── Scroll ──────────────────────────────────────────────────────────────────

let stickToBottom = false
/** The reader is at the bottom: images that load later keep it there. */
let followBottom = true

function isAtBottom(el: HTMLElement): boolean {
  return el.scrollHeight - el.scrollTop - el.clientHeight < 24
}

function scrollToBottom() {
  const el = scroller.value
  if (el) el.scrollTop = el.scrollHeight
}

function onScroll() {
  const el = scroller.value
  if (!el) return
  followBottom = isAtBottom(el)
  if (el.scrollTop < 300 && windowStart.value > 0) void loadOlder()
}

let loadingOlder = false
/** Render the previous page above, keeping the rows on screen where they are. */
async function loadOlder() {
  const el = scroller.value
  if (!el || loadingOlder) return
  loadingOlder = true
  const height = el.scrollHeight
  const top = el.scrollTop
  shown.value += PAGE_STEP
  await nextTick()
  el.scrollTop = top + (el.scrollHeight - height)
  loadingOlder = false
}

// Images (inline files, avatars) grow the thread after it rendered.
function onMediaLoad() {
  if (followBottom) scrollToBottom()
}

function jumpToBottom() {
  followBottom = true
  scrollToBottom()
}

// The thread keeps resizing after it opens (translations land, mrkdwn renders,
// the pane goes from a hidden tab to visible): stay on the newest message while
// the reader hasn't scrolled away.
const content = ref<HTMLElement | null>(null)
let resizeObserver: ResizeObserver | null = null

// A thread opens on its newest message.
onMounted(() => {
  jumpToBottom()
  resizeObserver = new ResizeObserver(() => {
    if (followBottom) scrollToBottom()
  })
  if (scroller.value) resizeObserver.observe(scroller.value)
  if (content.value) resizeObserver.observe(content.value)
})
onBeforeUnmount(() => resizeObserver?.disconnect())
// Coming back to the Slack tab (KeepAlive) re-attaches the DOM at scrollTop 0.
onActivated(() => nextTick(jumpToBottom))

watch(
  () => props.view.id,
  async () => {
    flipped.value = new Set()
    lightboxId.value = null
    resetWindow()
    await nextTick()
    jumpToBottom()
  },
)

// Before the DOM updates: was the reader at the bottom? After: follow new messages.
// Arrivals widen the window so the oldest rendered row stays put (a thread's
// first load, from 0, keeps the initial page).
watch(
  () => [props.view.id, props.view.messages.length] as const,
  ([id, now], prev) => {
    const [prevId, before] = prev ?? [id, 0]
    const el = scroller.value
    stickToBottom = !!el && isAtBottom(el)
    if (id === prevId && before && now > before) shown.value += now - before
  },
  { flush: 'pre' },
)
watch(
  () => props.view.messages.length,
  (now, before) => {
    const el = scroller.value
    if (el && stickToBottom && now > (before ?? 0)) el.scrollTop = el.scrollHeight
  },
  { flush: 'post' },
)
</script>

<template>
  <section class="flex min-w-0 flex-1 flex-col">
    <SlackThreadHeader
      :thread="view"
      :links="links"
      :renaming="renaming"
      :show-original="showOriginal"
      :refreshing="refreshing || isBusy(view.fetchStatus)"
      :copied-id="copiedId"
      :project-options="projectOptions"
      :can-rename="canRename"
      :can-delete="canDelete"
      :show-sessions="showSessions"
      :can-retranslate="canRetranslate"
      :can-translate="canTranslate"
      @start-rename="emit('startRename')"
      @commit-rename="emit('commitRename', $event)"
      @cancel-rename="emit('cancelRename')"
      @toggle-original="emit('toggleOriginal')"
      @refresh="emit('refresh')"
      @retranslate="emit('retranslate')"
      @translate-thread="emit('translateThread')"
      @open-in-slack="emit('openInSlack')"
      @set-project="emit('setProject', $event)"
      @open-run="emit('openRun', $event)"
      @unlink-run="emit('unlinkRun', $event)"
      @new-session="emit('newSession')"
      @copy-id="emit('copyId')"
      @delete="emit('delete')"
    >
      <template v-if="$slots['add-todo']" #add-todo><slot name="add-todo" /></template>
    </SlackThreadHeader>
    <SlackThreadBanner
      :thread="view"
      :progress="progress"
      :can-open-slack-settings="canOpenSlackSettings"
      @retry="retry"
      :can-open-discord-settings="canOpenDiscordSettings"
      @open-slack-settings="emit('openSlackSettings')"
      @open-discord-settings="emit('openDiscordSettings')"
    />

    <div
      ref="scroller"
      class="min-h-0 flex-1 overflow-y-auto pt-2 pb-4"
      @scroll.passive="onScroll"
      @load.capture="onMediaLoad"
    >
      <div ref="content">
        <!-- Legacy snapshot: the old markdown + its files until a re-fetch succeeds. -->
        <div v-if="showLegacy" class="px-5">
          <div class="markdown-output text-sm" @click="onLegacyClick" v-html="legacyHtml" />
          <SlackMessageFiles :files="legacyFiles" :provider="provider" class="mt-3" @open-image="lightboxId = $event" />
        </div>

        <p v-else-if="rows.length === 0" class="px-5 py-6 text-sm text-muted-foreground">
          {{ t('slackThread.empty') }}
        </p>

        <template v-else>
          <div v-if="windowStart > 0" class="flex justify-center pb-2">
            <Button variant="ghost" size="xs" @click="loadOlder">
              {{ t('slackThread.olderHidden', { n: Math.min(windowStart, PAGE_STEP) }, Math.min(windowStart, PAGE_STEP)) }}
            </Button>
          </div>
          <template v-for="(row, i) in visibleRows" :key="row.message.ts">
            <div
              v-if="windowStart + i === firstNewIndex"
              class="my-3 flex items-center gap-2 px-5 text-meta font-semibold text-destructive"
            >
              <span class="h-px flex-1 bg-destructive/50" />
              {{ t('slackThread.message.newDivider') }}
            </div>
            <SlackMessage
              :message="row.message"
              :continued="row.continued && i !== 0 && windowStart + i !== firstNewIndex"
              :ctx="ctx"
              :user="row.message.userId ? view.users[row.message.userId] ?? null : null"
              :files="filesOf(row.message.fileIds)"
              :show-original="showOriginalFor(row.message.ts)"
              :translating="translating"
              :hide-untranslated="view.untranslatedCount !== undefined"
              :provider="provider"
              :customer="customerOf(row.message.userId, row.message.botId)"
              @toggle-original="toggleMessage(row.message.ts)"
              @toggle-customer="toggleCustomer(row.message.userId)"
              @open-image="lightboxId = $event"
            />
            <div
              v-if="row.isParent && replyCount > 0"
              class="my-3 flex items-center gap-3 px-5 text-xs text-muted-foreground"
            >
              <span class="shrink-0 font-medium">{{ t('slackThread.replies', { n: replyCount }, replyCount) }}</span>
              <span class="h-px flex-1 bg-border" />
            </div>
          </template>
        </template>
      </div>
    </div>

    <!-- Discord M1: reply not yet supported — show a short notice instead. -->
    <div
      v-if="isDiscord"
      class="shrink-0 border-t border-border bg-muted/40 px-5 py-3 text-xs text-muted-foreground"
    >
      {{ t('slackThread.reply.discordUnsupported') }}
    </div>
    <SlackReplyComposer
      v-else-if="view.threadUrl && onSend"
      :thread-id="view.id"
      :on-send="(text) => onSend!(view.id, text)"
      :on-translate="onTranslate"
    />

    <SlackImageLightbox
      v-if="lightboxId"
      :images="images"
      :current-id="lightboxId"
      @select="lightboxId = $event"
      @close="lightboxId = null"
    />
  </section>
</template>
