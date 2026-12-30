<script setup lang="ts">
/**
 * Single-run focus screen (Phase 4): the connection/trust header, the scrollable
 * {@link StreamLog} (auto-scroll-to-bottom), the {@link ControllerPermissionPrompt}
 * when a permission is pending, and the {@link SessionComposer} at the bottom.
 *
 * Backend-agnostic: state comes in as props; user intent goes out as events. The
 * parent (`App.vue`) wires events to the {@link ControllerConnection}.
 */
import { computed, inject, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  ArrowDown, WifiOff,
} from 'lucide-vue-next'
import StreamLog from '@/components/StreamLog.vue'
import type { StreamEntry } from '@/lib/streamEvents'
import type { PermissionRequest } from '@/components/PermissionPrompt.vue'
import WorkersChip from './WorkersChip.vue'
import WorkersSheet from './WorkersSheet.vue'
import { useConductorWorkers } from '../composables/useConductorWorkers'
import { sessionStatusKind } from '@/lib/controllerSessionStatus'
import type { FetchedModel } from '@/lib/engineOptions'
import ControllerPermissionPrompt from './ControllerPermissionPrompt.vue'
import RunActionSheet from './RunActionSheet.vue'
import SessionComposer, { type ComposerTurn } from './SessionComposer.vue'
import SessionFoldedChips from './SessionFoldedChips.vue'
import PhoneSessionHeader from './PhoneSessionHeader.vue'
import PhoneDetailsSheet from './PhoneDetailsSheet.vue'
import { foldedChips, foldedStatusTone, type FoldedChip } from '@/lib/controllerComposer'
import { useViewport } from '../composables/useViewport'
import { useChatMotion } from '../composables/useChatMotion'
import { trackWindowActivity } from '@/lib/windowActivity'
import { sheetHeight } from '@/lib/controllerSheet'
import { useOlderHistory } from '../useOlderHistory'
import type { ConnStatus } from '../connection'
import type {
  QuestionAnswers,
  RemoteDecision, RunAttentionNotice, RunInfo, SavedPromptInfo, SlashCommand,
} from '../protocol'
import type { OutboxEntry } from '../outbox'
// B3: open files / changed files (state in the injected file store).
import { lineAwareMatcher } from '@/lib/sessionChanges'
import { changedFiles as listChangedFiles } from '@/lib/toolFiles'
import { memoOnTools } from '@/lib/entryCache'
import { FILE_STORE_KEY } from '../fileStore'
import SessionFiles from './SessionFiles.vue'

const props = defineProps<{
  /** The run (or draft) on screen; a change re-pins the view to the bottom. */
  runKey: string | null
  /** The Host accepts Always from a Controller. */
  allowAlways?: boolean
  title: string
  status: ConnStatus
  live: boolean
  hostFingerprint: string | null
  decodeErrors: number
  notice: string | null
  entries: StreamEntry[]
  /** The Host has log lines above what `entries` hold ("load older"). */
  hasOlder?: boolean
  loadingOlder?: boolean
  running: boolean
  pending: PermissionRequest | null
  renderText: (md: string) => string
  slashCommands: SlashCommand[]
  /** The Host's saved prompt library (composer picker). */
  savedPrompts: SavedPromptInfo[]
  projectFiles: string[]
  permissionMode: string
  /** Model pinned for this run; null = no pin (follow Settings). */
  modelPin?: string | null
  /** Whether the Host supports settings-driven runs (model-pin UI). */
  hasSettingsDriven?: boolean
  /** The engine the run is on (from runMeta), for handoff direction and model lookup. */
  effectiveEngine?: string
  /** Discovered models pushed by the Host (for the model-pin picker and label). */
  discoveredModels?: { codex: FetchedModel[] }
  sending: boolean
  /** Context-window occupancy (tokens) for the usage bar. */
  contextTokens: number
  /** Model id from system.init (resolves the context limit). */
  contextModel: string | null
  /** Other runs awaiting a permission decision. Surfaced as a tappable banner
   * (to the Inbox) so a prompt in a run the user is not watching is never
   * silently queued. */
  pendingElsewhere: string[]
  /** A7: True while the history replay is in flight (run opened, no entries yet). */
  historyLoading?: boolean
  /** B6: Messages queued while offline. */
  outboxEntries?: OutboxEntry[]
  /** The id of the run currently on screen (for action sheet dispatch). */
  runId?: string | null
  /** The open run's list row (its real type/status for the ⋯ sheet), if known. */
  runInfo?: RunInfo | null
  /** Whether the current run is pinned (for toggle label). */
  runPinned?: boolean
  /** Whether the current run is protected (delete disabled). */
  runProtected?: boolean
  /** Whether the Host supports run lifecycle actions. */
  hasRunActions?: boolean
  /** Whether the Host supports editing and resending messages. */
  canEditMessages?: boolean
  /** Active liveness notices for the run currently on screen. */
  attention: RunAttentionNotice[]
  /** Whether the Host supports cross-engine handoff (FEATURE_HANDOFF). */
  hasHandoff?: boolean
  /** Whether the Host supports engine switching before the first message. */
  hasPreStartEngine?: boolean
  /** The Settings default engine (`claude`/`codex`); absent from an older Host. */
  settingsDefaultEngine?: string | null
  /** The Settings default model for the current engine (shown as Default chip label). */
  settingsDefaultModel?: string | null
}>()

const emit = defineEmits<{
  send: [turn: ComposerTurn]
  cancel: []
  decide: [decision: RemoteDecision]
  answer: [answers: QuestionAnswers]
  back: []
  openInbox: []
  clearNotice: []
  cancelOutbox: [id: string]
  stopAttention: []
  'update:permissionMode': [value: string]
  'select-model-pin': [model: string | null]
  requestFiles: []
  requestSavedPrompts: []
  loadOlder: []
  'run-rename': [runId: string, title: string]
  'run-toggle-pin': [runId: string]
  'run-mark-unread': [runId: string]
  'run-rerun': [runId: string]
  'run-delete': [runId: string]
  handoff: [targetEngine: string]
  'set-engine': [engine: string | null]
  /** The composer's draft holds something (once typed in): see SessionComposer. */
  draftChange: [hasDraft: boolean]
}>()

const { t } = useI18n()
// A1: Adapt to iOS soft-keyboard viewport changes so the composer stays visible.
// iOS also scrolls the visual viewport down inside the layout one when the
// keyboard opens (offsetTop > 0): follow it, or the header is cut off above.
// `top` on the (relative) shell, not a transform, so the fixed file sheets
// inside keep the window as their containing block.
const { height: viewportHeight, offsetTop: viewportTop, keyboardOpen } = useViewport()
const shellStyle = computed(() =>
  viewportHeight.value
    ? { height: `${viewportHeight.value}px`, top: viewportTop.value ? `${viewportTop.value}px` : undefined }
    : undefined,
)

const isActive = computed(() => props.status === 'connected')

// A3 sheet over the stream: keep the last lines, "Newest" and the files chip
// clear of the collapsed sheet (the expanded one covers them on purpose).
const sheetClearance = computed(() => (props.pending ? sheetHeight(viewportHeight.value, false) : null))
// Room for the files chip lifted onto the sheet's top edge.
const CHIP_ROOM = '3rem'

const files = inject(FILE_STORE_KEY, null)

// ── P4: header status chip + "project · model" ──────────────────────────────
const runStatus = computed(() => (props.runInfo?.id === props.runId ? props.runInfo?.status ?? null : null))
const statusKind = computed(() =>
  sessionStatusKind({
    hasRun: !!props.runId,
    running: props.running,
    pending: !!props.pending,
    runStatus: runStatus.value,
  }),
)
// ── P2: conductor workers (chip on the status line → bottom sheet) ──────────
const workers = useConductorWorkers()
const workersOpen = ref(false)
const detailsOpen = ref(false)
watch(() => props.runKey, () => { workersOpen.value = false; detailsOpen.value = false })

// ── P1: while typing, fold the strips above the stream into one chip row ────
const isTouch = typeof window !== 'undefined' && !!window.matchMedia?.('(pointer: coarse)').matches
const composerFocused = ref(false)
const folded = computed(() => composerFocused.value && (keyboardOpen.value || isTouch))
// Only the count shows here: the file list (no line diffs), and only re-read
// when a tool entry changed, not on every streamed text delta.
const changedFileCount = memoOnTools((entries: readonly StreamEntry[]) => listChangedFiles(entries).length)
const changedFiles = computed(() => (files ? changedFileCount(props.entries) : 0))
const chips = computed(() =>
  foldedChips({
    attentionCount: props.attention.length,
    statusTone: foldedStatusTone({
      notice: props.notice,
      pendingElsewhere: props.pendingElsewhere.length,
      decodeErrors: props.decodeErrors,
    }),
    changedFiles: changedFiles.value,
  }),
)
/** A chip re-expands what it stands for: dropping the keyboard unfolds the row. */
function onChip(kind: FoldedChip['kind'] | 'workers'): void {
  ;(document.activeElement as HTMLElement | null)?.blur?.()
  composerFocused.value = false
  if (kind === 'files' && files) files.state.changesOpen = true
  if (kind === 'workers') workersOpen.value = true
}
const fileMatcher = computed(() => (files?.enabled() ? lineAwareMatcher(props.projectFiles) : undefined))
function openUrl(url: string): void {
  window.open(url, '_blank', 'noopener,noreferrer')
}

// ── action sheet + composer prefill ─────────────────────────────────────────
const showMenu = ref(false)
const composerRef = ref<InstanceType<typeof SessionComposer> | null>(null)

function handleEditMessage(text: string) {
  composerRef.value?.insertText(text)
}

function runInfoForSheet() {
  if (!props.runId) return null
  if (props.runInfo?.id === props.runId) return props.runInfo
  return {
    id: props.runId,
    project_id: '',
    project_name: '',
    type: 'session',
    status: 'done',
    engine: '',
    created_at: '',
    pinned: props.runPinned ?? false,
    protected: props.runProtected ?? false,
  }
}

// ── chat motion ─────────────────────────────────────────────────────────────
// The desktop's chat motion (StreamLog `motion`), adapted to the phone: off
// under reduced motion, where the screen stays exactly as it was without it.
// Shimmer plays only while the page is visible and focused (`data-window-
// active`); tracked from here too, so turning motion on later still has it.
const motion = useChatMotion()
trackWindowActivity()

// ── auto-scroll ─────────────────────────────────────────────────────────────
const mainEl = ref<HTMLElement | null>(null)
const stickToBottom = ref(true)
const pointerDownInStream = ref(false)
let lastStreamInteractionAt = 0
const STREAM_INTERACTION_COOLDOWN = 600

function scrollToBottom(): void {
  const el = mainEl.value
  if (el) el.scrollTop = el.scrollHeight
}

// A touch / trackpad scroll fires several events per frame, and reading
// `scrollHeight` in each forces a layout mid-scroll. Read once per frame.
let scrollFrame = 0
function onScroll(): void {
  if (scrollFrame) return
  scrollFrame = requestAnimationFrame(() => {
    scrollFrame = 0
    const el = mainEl.value
    if (!el) return
    // Gliding down to the newest (`jumpToNewest`): still "at the bottom".
    if (performance.now() >= glideUntil) {
      stickToBottom.value = el.scrollHeight - el.scrollTop - el.clientHeight < 80
    }
    older.onScroll()
  })
}

// Follow new output at most once per frame (several entries can land in one).
let bottomFrame = 0
function scheduleScrollToBottom(): void {
  if (bottomFrame) return
  bottomFrame = requestAnimationFrame(() => {
    bottomFrame = 0
    if (shouldAutoScroll()) scrollToBottom()
  })
}

const older = useOlderHistory({
  scroller: mainEl,
  entries: () => props.entries,
  hasOlder: () => !!props.hasOlder,
  loading: () => !!props.loadingOlder,
  request: () => emit('loadOlder'),
})

function onStreamPointerDown(): void {
  // A finger on the transcript takes over from a Newest glide.
  glideUntil = 0
  pointerDownInStream.value = true
  lastStreamInteractionAt = Date.now()
}

function onWindowPointerUp(): void {
  if (pointerDownInStream.value) lastStreamInteractionAt = Date.now()
  pointerDownInStream.value = false
}

function hasStreamSelection(): boolean {
  const selection = window.getSelection()
  const el = mainEl.value
  if (!selection || selection.isCollapsed || !el) return false
  return (
    (selection.anchorNode !== null && el.contains(selection.anchorNode)) ||
    (selection.focusNode !== null && el.contains(selection.focusNode))
  )
}

function shouldAutoScroll(): boolean {
  return (
    stickToBottom.value &&
    !pointerDownInStream.value &&
    Date.now() - lastStreamInteractionAt >= STREAM_INTERACTION_COOLDOWN &&
    !hasStreamSelection()
  )
}

watch(
  () => props.entries.length,
  (len, prevLen) => {
    // Older entries are landing above the reader: they stay where they are.
    if (older.anchored()) return
    // Your own turn just went out: always show it (and the reply under it).
    if (len > (prevLen ?? 0) && props.entries[len - 1]?.kind === 'user') {
      pinToBottom()
      return
    }
    if (!shouldAutoScroll()) return
    // Re-checked in the frame after Vue patches the stream: the user may start
    // selecting text after this watcher queued the update.
    scheduleScrollToBottom()
  },
)

/** Land on the newest message: on open, on switching run and after a history
 * replay (which swaps the whole entries array, often from empty). */
function pinToBottom(): void {
  stickToBottom.value = true
  void nextTick(() => {
    scrollToBottom()
    // Markdown / images may lay out a frame later; the ResizeObserver keeps up
    // after that, this covers the first paint.
    requestAnimationFrame(scrollToBottom)
  })
}

watch(() => props.runKey, pinToBottom)
watch(
  () => props.entries,
  (next, prev) => {
    if (!prev?.length && next.length) pinToBottom()
  },
)

/** Jump back down from the floating "Newest" button: with motion, a glide,
 * then an instant catch-up for whatever grew meanwhile. */
const GLIDE_MS = 600
let glideUntil = 0
let glideTimer: ReturnType<typeof setTimeout> | undefined
function jumpToNewest(): void {
  stickToBottom.value = true
  const el = mainEl.value
  if (motion.value && el && typeof el.scrollTo === 'function') {
    glideUntil = performance.now() + GLIDE_MS
    el.scrollTo({ top: el.scrollHeight, behavior: 'smooth' })
    clearTimeout(glideTimer)
    glideTimer = setTimeout(() => {
      glideUntil = 0
      if (shouldAutoScroll()) scrollToBottom()
    }, GLIDE_MS)
    return
  }
  scrollToBottom()
}

// Content grows without a scroll event (Markdown rendering, images, a tool
// result expanding) and the viewport shrinks when the permission prompt opens.
// Either way: if the user was at the bottom, keep them there.
const contentEl = ref<HTMLElement | null>(null)
let resizeObserver: ResizeObserver | null = null

onMounted(() => {
  window.addEventListener('pointerup', onWindowPointerUp)
  // A finger that scrolls ends in pointercancel, not pointerup (iOS / Android
  // take the gesture over): without this the stream stayed "held" for good
  // and stopped following new messages after the first swipe.
  window.addEventListener('pointercancel', onWindowPointerUp)
  if (typeof ResizeObserver !== 'undefined') {
    resizeObserver = new ResizeObserver(() => {
      if (shouldAutoScroll()) scrollToBottom()
    })
    if (mainEl.value) resizeObserver.observe(mainEl.value)
    if (contentEl.value) resizeObserver.observe(contentEl.value)
  }
  pinToBottom()
})
onUnmounted(() => {
  window.removeEventListener('pointerup', onWindowPointerUp)
  window.removeEventListener('pointercancel', onWindowPointerUp)
  resizeObserver?.disconnect()
  cancelAnimationFrame(scrollFrame)
  cancelAnimationFrame(bottomFrame)
  clearTimeout(glideTimer)
})
</script>

<template>
  <!-- A1: shellStyle binds visualViewport.height (and offsetTop) on iOS so the layout adapts to
       the soft keyboard without relying on dvh alone (buggy on older WebKit). -->
  <div
    class="app-shell ctl-shell-flush relative flex min-h-0 flex-col bg-background text-foreground"
    :class="{ 'phone-motion': motion }"
    :style="[{ height: shellStyle?.height ?? '100dvh' }, shellStyle ?? {}]"
  >
    <!-- Phone session header: replaces ControllerHeader + SessionTitle + ConnectionBadge
         + WorkerParentLink + SessionStatusStrip + RunAttentionBanner -->
    <PhoneSessionHeader
      :title="title"
      :status-kind="statusKind"
      :project-name="runInfo?.id === runId ? (runInfo?.project_name ?? null) : null"
      :parent-title="workers.parentTitle.value || undefined"
      :parent-id="workers.parentId.value ?? null"
      :context-tokens="contextTokens"
      :context-model="contextModel"
      :pending-elsewhere="pendingElsewhere"
      :notice="notice"
      :decode-errors="decodeErrors"
      :attention="attention"
      :pending="!!pending"
      :workers="{ show: workers.show.value, running: workers.summary.value.running, total: workers.summary.value.total }"
      :running="running"
      :has-run-actions="hasRunActions && !!runId"
      :folded="folded"
      @back="emit('back')"
      @more="showMenu = true"
      @open-details="detailsOpen = true"
      @open-workers="workersOpen = true"
      @open-inbox="emit('openInbox')"
      @clear-notice="emit('clearNotice')"
      @stop-attention="emit('stopAttention')"
      @open-conductor="workers.parentId.value ? workers.open(workers.parentId.value) : undefined"
    />

    <!-- Run action sheet for the ⋯ button -->
    <RunActionSheet
      v-if="showMenu"
      :run="runInfoForSheet()"
      :has-run-actions="!!hasRunActions"
      @close="showMenu = false"
      @rename="(title) => { if (runId) { emit('run-rename', runId, title) } showMenu = false }"
      @toggle-pin="() => { if (runId) emit('run-toggle-pin', runId); showMenu = false }"
      @mark-unread="() => { if (runId) emit('run-mark-unread', runId); showMenu = false }"
      @rerun="() => { if (runId) emit('run-rerun', runId); showMenu = false }"
      @delete="() => { if (runId) emit('run-delete', runId); showMenu = false }"
    />

    <!-- While typing: fold strips into one chip row. Workers chip stays here when folded. -->
    <SessionFoldedChips v-if="folded && (chips.length || workers.show.value)" :chips="chips" @select="onChip">
      <template #leading>
        <WorkersChip
          v-if="workers.show.value"
          v-bind="workers.summary.value"
          @open="onChip('workers')"
        />
      </template>
    </SessionFoldedChips>

    <WorkersSheet v-if="workersOpen && workers.show.value" :workers="workers" @close="workersOpen = false" />

    <!-- Details sheet (opened from row 3 of PhoneSessionHeader) -->
    <PhoneDetailsSheet
      v-if="detailsOpen"
      :title="title"
      :context-tokens="contextTokens"
      :context-model="contextModel"
      :workers-count="workers.show.value ? `${workers.summary.value.running}/${workers.summary.value.total}` : null"
      @close="detailsOpen = false"
      @open-workers="workersOpen = true; detailsOpen = false"
    />

    <!-- Stream -->
    <div class="relative flex-1 min-h-0 flex flex-col">
      <main
        ref="mainEl"
        class="flex-1 min-h-0 overflow-auto px-3 py-3"
        :style="sheetClearance ? { paddingBottom: `calc(${sheetClearance} + ${CHIP_ROOM})` } : undefined"
        @scroll="onScroll"
        @pointerdown="onStreamPointerDown"
      >
        <div ref="contentEl">
          <!-- A7: Loading skeleton shown while history replay is in flight -->
          <div v-if="historyLoading && !entries.length" class="space-y-3 py-2">
            <div
              v-for="i in 4"
              :key="i"
              class="animate-pulse rounded-md bg-muted/40"
              :style="{ height: '3rem', width: `${55 + i * 10}%` }"
            />
            <p class="text-xs text-muted-foreground/60 text-center pt-2">
              {{ t('controller.session.loadingHistory') }}
            </p>
          </div>
          <!-- A7: Offline / disconnected state (no history, not loading) -->
          <div
            v-else-if="!isActive && !historyLoading && !entries.length"
            class="flex flex-col items-center justify-center gap-3 py-16 text-center"
          >
            <WifiOff class="h-10 w-10 text-muted-foreground/40" :stroke-width="1.5" />
            <p class="text-sm text-muted-foreground">{{ t('controller.session.disconnectedRetrying') }}</p>
          </div>
          <!-- Normal stream (B5: "Load older" above it when the Host has more) -->
          <template v-else>
            <div v-if="hasOlder" class="flex justify-center pb-3">
              <button
                class="rounded-full border border-border bg-card px-3 py-1 text-xs text-subtle-foreground hover:text-foreground transition-colors cursor-pointer disabled:cursor-default"
                :disabled="loadingOlder"
                @click="older.load()"
              >
                {{ loadingOlder ? t('controller.session.loadingOlder') : t('controller.session.loadOlder') }}
              </button>
            </div>
            <StreamLog
              :entries="entries" :running="running" :render-text="renderText" :file-matcher="fileMatcher"
              :can-edit-messages="canEditMessages" :reset-key="runKey"
              :motion="motion" :status-tokens="motion ? contextTokens : undefined"
              :awaiting-input="motion && !!pending"
              @open-file="(p, l) => files?.open(p, l)" @open-url="openUrl" @edit-message="handleEditMessage"
            />
          </template>
        </div>
      </main>
      <!-- With motion, fades and scales in and out (`motion-pop`, chat-motion.css). -->
      <Transition name="motion-pop" :css="motion">
      <button
        v-if="!stickToBottom && entries.length"
        class="phone-newest absolute bottom-3 z-10 left-1/2 -translate-x-1/2 inline-flex items-center gap-1 rounded-full border border-border bg-card px-3 py-1.5 text-xs font-medium text-foreground shadow-md hover:bg-accent transition-colors cursor-pointer"
        :style="sheetClearance ? { bottom: `calc(${sheetClearance} + ${CHIP_ROOM})` } : undefined"
        @click="jumpToNewest"
      >
        <ArrowDown class="h-3.5 w-3.5" :stroke-width="2" /> {{ t('controller.session.newest') }}
      </button>
      </Transition>
    </div>

    <!-- B3: changed-files chip, just above the composer — lifted onto the
         collapsed permission sheet's top edge while a prompt is pending. -->
    <div
      :class="sheetClearance ? 'absolute inset-x-0 z-10 flex flex-col' : 'shrink-0 flex flex-col'"
      :style="sheetClearance ? { bottom: sheetClearance } : undefined"
    >
      <SessionFiles :run-key="runKey" :entries="entries" :render-text="renderText" :hide-chip="folded" />
    </div>

    <!-- Permission prompt: bottom sheet overlay so the transcript isn't squeezed.
         With motion it slides up with one amber pulse and fades out when
         answered, over the composer that replaces it (phone-motion.css). -->
    <Transition name="motion-perm" :css="motion">
    <div v-if="pending" class="phone-perm-sheet absolute inset-x-0 bottom-0 z-10">
      <ControllerPermissionPrompt
        :request="pending"
        :allow-always="allowAlways"
        :render-text="renderText"
        :viewport-height="viewportHeight"
        :can-stop="running"
        @decide="emit('decide', $event)"
        @stop="emit('cancel')"
        @answer="emit('answer', $event)"
      />
    </div>
    </Transition>

    <!-- Composer -->
    <SessionComposer
      v-if="!pending"
      ref="composerRef"
      :motion="motion"
      :slash-commands="slashCommands"
      :saved-prompts="savedPrompts"
      :project-files="projectFiles"
      :model-pin="modelPin"
      :has-settings-driven="hasSettingsDriven"
      :effective-engine="effectiveEngine"
      :discovered-models="discoveredModels"
      :permission-mode="permissionMode"
      :running="running"
      :sending="sending"
      :disabled="!isActive"
      :run-id="runId"
      :draft-key="runKey"
      :outbox-entries="outboxEntries"
      :has-handoff="hasHandoff"
      :has-pre-start-engine="hasPreStartEngine"
      :settings-default-engine="settingsDefaultEngine ?? null"
      :run-status="runStatus ?? undefined"
      :settings-default-model="settingsDefaultModel ?? (runInfo?.id === runId ? runInfo?.model ?? null : null)"
      :viewport-height="viewportHeight"
      :keyboard-open="keyboardOpen"
      @focus-change="composerFocused = $event"
      @draft-change="emit('draftChange', $event)"
      @send="emit('send', $event)"
      @cancel="emit('cancel')"
      @cancel-outbox="emit('cancelOutbox', $event)"
      @update:permission-mode="emit('update:permissionMode', $event)"
      @select-model-pin="emit('select-model-pin', $event)"
      @request-files="emit('requestFiles')"
      @request-saved-prompts="emit('requestSavedPrompts')"
      @handoff="emit('handoff', $event)"
      @set-engine="emit('set-engine', $event)"
    />
  </div>
</template>
