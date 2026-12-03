<script setup lang="ts">
/**
 * Slack Threads tab of the phone Controller: a list of tracked threads with
 * an inline detail pane and a reply composer.
 */
import { computed, nextTick, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { ChevronLeft, Loader2, RefreshCw, Send } from 'lucide-vue-next'
import { Button } from '@/components/ui'
import { relativeAge } from '@/lib/itemText'
import ControllerErrorBanner from './ControllerErrorBanner.vue'
import ListState from './ListState.vue'
import type { SlackThreadSummaryInfo, SlackThreadDetailInfo } from '../protocol'

const props = defineProps<{
  /** null until the first `slack_thread_list` arrives. */
  threads: SlackThreadSummaryInfo[] | null
  /** The detail for the currently open thread, if any. */
  detail: SlackThreadDetailInfo | null
  /** The id of the thread being fetched for detail. */
  detailId: string | null
  /** The detail request failed. */
  detailFailed: boolean
  /** A refresh of the open thread is in flight. */
  detailRefreshing?: boolean
  /** The list request failed. */
  failed?: boolean
  /** Thread ids with an action in flight. */
  busy: Record<string, true>
  /** The last refused action, already translated. */
  error: string | null
}>()

const emit = defineEmits<{
  load: []
  get: [id: string]
  /** `done(accepted)`: the draft is cleared only once the Host accepted it. */
  reply: [id: string, text: string, clientMsgId: string, done: (accepted: boolean) => void]
  refresh: [id: string]
  retry: []
  back: []
  'clear-error': []
}>()

const { t } = useI18n()

// Whether we are showing a thread detail.
const showingDetail = computed(() => props.detailId !== null)

const replyText = ref('')
// One id per draft, kept across retries so a re-send after a lost ack posts once.
function newMsgId(): string {
  return typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID()
    : `slack-${Date.now()}-${Math.random().toString(36).slice(2)}`
}
let draftMsgId = newMsgId()
watch(replyText, (now, before) => {
  // A different message is a new draft.
  if (now.trim() !== before.trim()) draftMsgId = newMsgId()
})

function onSelectThread(thread: SlackThreadSummaryInfo): void {
  replyText.value = ''
  emit('get', thread.id)
}

function onBack(): void {
  replyText.value = ''
  emit('back')
}

// Scroll the message pane to the newest message: when a thread opens and
// after a reply is sent (once the re-read thread has arrived).
const scrollEl = ref<HTMLElement | null>(null)
let scrollOnNextDetail = true
function scrollToBottom(): void {
  void nextTick(() => {
    const el = scrollEl.value
    if (el) el.scrollTop = el.scrollHeight
  })
}
watch(
  () => props.detailId,
  () => {
    scrollOnNextDetail = true
  },
)
watch(
  () => props.detail,
  (detail) => {
    if (!detail || !scrollOnNextDetail) return
    scrollOnNextDetail = false
    scrollToBottom()
  },
  { immediate: true },
)

function onSendReply(): void {
  const text = replyText.value.trim()
  if (!text || !props.detailId) return
  emit('reply', props.detailId, text, draftMsgId, (accepted) => {
    if (!accepted) return
    if (replyText.value.trim() === text) replyText.value = ''
    scrollOnNextDetail = true
  })
}

function onRefresh(): void {
  if (props.detailId) emit('refresh', props.detailId)
}

function onRetryDetail(): void {
  if (props.detailId) emit('get', props.detailId)
}

// On a touch keyboard Return inserts a newline and only the Send button sends;
// with a hardware keyboard Enter sends and Shift+Enter adds a newline.
const isTouchDevice =
  typeof window !== 'undefined' && !!window.matchMedia?.('(pointer: coarse), (hover: none)').matches

function onReplyKeydown(e: KeyboardEvent): void {
  if (e.key !== 'Enter' || e.shiftKey || e.isComposing || isTouchDevice) return
  e.preventDefault()
  onSendReply()
}
</script>

<template>
  <div class="relative flex h-full min-h-0 flex-col text-foreground">
    <ControllerErrorBanner v-if="error" :message="error" @dismiss="emit('clear-error')" />

    <!-- Thread list -->
    <template v-if="!showingDetail">
      <main class="flex-1 min-h-0 overflow-auto px-3 pt-3 pb-6">
        <ListState
          :failed="threads === null && failed"
          :loading="threads === null"
          :empty="!threads?.length"
          :empty-text="t('controller.slack.empty')"
          @retry="emit('retry')"
        >
          <div class="ui-card overflow-hidden rounded-xl border border-border bg-card">
            <button
              v-for="thread in threads ?? []"
              :key="thread.id"
              type="button"
              class="flex w-full flex-col px-3 py-2.5 border-b border-border/60 last:border-b-0 text-left cursor-pointer hover:bg-accent/50 transition-colors"
              @click="onSelectThread(thread)"
            >
              <div class="flex items-baseline gap-2 text-meta text-muted-foreground">
                <span class="min-w-0 flex-1 truncate">
                  <template v-if="thread.workspace">{{ thread.workspace }}</template>
                  <template v-if="thread.workspace && thread.channel"> · </template>
                  <template v-if="thread.channel">#{{ thread.channel }}</template>
                </span>
                <span class="shrink-0">{{ relativeAge(thread.updated_at) }}</span>
                <span
                  v-if="thread.new_count > 0"
                  class="shrink-0 min-w-5 h-5 px-1.5 rounded-full bg-warning text-2xs leading-5 text-warning-foreground text-center tabular-nums"
                >
                  {{ thread.new_count > 99 ? '99+' : thread.new_count }}
                </span>
              </div>
              <p class="mt-0.5 text-sm font-medium line-clamp-1">{{ thread.title }}</p>
              <p v-if="thread.preview" class="mt-0.5 text-xs text-muted-foreground line-clamp-2">
                {{ thread.preview }}
              </p>
            </button>
          </div>
        </ListState>
      </main>
    </template>

    <!-- Thread detail -->
    <template v-else>
      <div class="shrink-0 flex items-center gap-2 border-b border-border/40 px-2 py-1.5">
        <Button variant="ghost" size="icon-sm" class="relative before:absolute before:-inset-2" :aria-label="t('controller.slack.back')" @click="onBack">
          <ChevronLeft class="h-4 w-4" :stroke-width="2" />
        </Button>
        <span class="flex-1 min-w-0 truncate text-sm font-medium">
          {{ detail?.title ?? detailId ?? '' }}
        </span>
        <Button
          variant="ghost"
          size="icon-sm"
          class="relative before:absolute before:-inset-2"
          :disabled="!detailId || !!busy[detailId] || detailRefreshing"
          :title="t('controller.slack.refresh')"
          :aria-label="t('controller.slack.refresh')"
          :aria-busy="detailRefreshing || undefined"
          @click="onRefresh"
        >
          <RefreshCw class="h-3.5 w-3.5" :class="detailRefreshing && 'animate-spin'" :stroke-width="2" />
        </Button>
      </div>

      <main ref="scrollEl" class="flex-1 min-h-0 overflow-auto px-3 pt-3 pb-2">
        <ListState
          :failed="detail === null && detailFailed"
          :loading="detail === null"
          @retry="onRetryDetail"
        >
          <div class="flex flex-col gap-3 pb-2">
            <div
              v-for="msg in detail?.messages ?? []"
              :key="msg.ts"
              class="rounded-xl border border-border bg-card px-3 py-2"
            >
              <div class="flex items-baseline gap-2 text-meta text-muted-foreground mb-0.5">
                <span class="font-medium text-xs text-foreground">{{ msg.author_name }}</span>
                <span v-if="msg.is_bot" class="text-2xs rounded-full border border-border px-1 py-px">bot</span>
                <span class="ml-auto shrink-0">{{ relativeAge(msg.posted_at) }}</span>
              </div>
              <p class="text-sm whitespace-pre-wrap break-words">{{ msg.text }}</p>
            </div>
          </div>
        </ListState>
      </main>

      <!-- Reply composer -->
      <div class="shrink-0 border-t border-border/40 px-3 py-2 flex items-end gap-2">
        <textarea
          v-model="replyText"
          rows="2"
          class="flex-1 min-w-0 resize-none rounded-lg border border-border bg-background px-3 py-2 text-sm text-foreground placeholder:text-muted-foreground focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          :placeholder="t('controller.slack.replyPlaceholder')"
          @keydown="onReplyKeydown"
        />
        <Button
          variant="primary"
          size="icon-sm"
          :disabled="!replyText.trim() || !detailId || (!!detailId && !!busy[detailId])"
          :title="t('controller.slack.sendReply')"
          :aria-label="t('controller.slack.sendReply')"
          @click="onSendReply"
        >
          <Loader2 v-if="detailId && busy[detailId]" class="h-4 w-4 animate-spin" :stroke-width="2" />
          <Send v-else class="h-4 w-4" :stroke-width="2" />
        </Button>
      </div>
    </template>
  </div>
</template>
