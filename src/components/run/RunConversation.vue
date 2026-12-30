<script setup lang="ts">
// The session screen's transcript scroller: a loading state, "show earlier /
// later" pagers around the StreamLog, or — for logs older than the stream
// format — the pre-rendered Markdown. The container owns the scrolling logic
// and reads the element through `el`. Its StreamLog renders with chat motion
// (both users — the desktop app and the desktop web layout — want it).
import { ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { Loader2 } from 'lucide-vue-next'
import StreamLog from '@/components/StreamLog.vue'
import { decorateFileLinks } from '@/lib/fileLinks'
import { vMermaid } from '@/lib/mermaid'
import { vCopyCode } from '@/lib/copyCode'
import type { ImageAttachment, StreamEntry } from '@/lib/streamEvents'

type Matcher = (raw: string) => string | null

defineProps<{
  entries: StreamEntry[]
  running?: boolean
  awaitingInput?: boolean
  renderText: (md: string, skipCache?: boolean) => string
  fileMatcher?: Matcher
  canEditMessages?: boolean
  /** The log's identity (run id): StreamLog drops per-entry UI state on change. */
  resetKey?: string | null
  /** Context tokens, shown on the live status line when known. */
  statusTokens?: number
  /** Reading the log: a spinner with `loadingText` instead of the transcript. */
  loading?: boolean
  loadingText?: string
  /** Render the StreamLog (else `legacyHtml`, a pre-stream log). */
  hasStream: boolean
  legacyHtml?: string
  /** The streaming cursor under the legacy output. */
  legacyCursor?: boolean
  /** Older / newer records exist beyond the loaded window. */
  hasOlder?: boolean
  hasNewer?: boolean
  loadingMore?: boolean
  olderLabel?: string
  newerLabel?: string
}>()

const emit = defineEmits<{
  scroll: [e: Event]
  pointerdown: [e: PointerEvent]
  older: []
  newer: []
  'open-file': [path: string, line?: number | null]
  'open-url': [url: string]
  'edit-message': [text: string, images: ImageAttachment[]]
  /** A click in the legacy Markdown (file links, anchors). */
  'prose-click': [e: MouseEvent]
}>()

const { t } = useI18n()

// Marks inline `<code>` naming a project file as a clickable link. Bound as
// `v-file-links="fileMatcher"` so the render reads it: a late file list then
// re-renders the container and lands in `updated`.
const vFileLinks = {
  mounted: (el: HTMLElement, b: { value?: Matcher }) => { if (b.value) decorateFileLinks(el, b.value) },
  updated: (el: HTMLElement, b: { value?: Matcher }) => { if (b.value) decorateFileLinks(el, b.value) },
}

const el = ref<HTMLDivElement | null>(null)
defineExpose({ el })
</script>

<template>
  <div
    ref="el"
    class="flex-1 min-h-0 overflow-auto p-4"
    @scroll="emit('scroll', $event)"
    @pointerdown="emit('pointerdown', $event)"
  >
    <!-- Loading animation while the log is read + parsed. -->
    <div
      v-if="loading"
      class="flex h-full flex-col items-center justify-center gap-3 text-muted-foreground"
    >
      <Loader2 class="h-6 w-6 animate-spin text-primary" :stroke-width="2" />
      <span class="text-xs">{{ loadingText }}</span>
    </div>
    <template v-else-if="hasStream">
      <!-- Fetch the next window of older records on demand. Opening a run only
           reads its tail, so the first paint stays fast no matter how long the
           conversation got. -->
      <div v-if="hasOlder" class="mb-3 flex justify-center">
        <button
          type="button"
          class="rounded-full border border-border bg-muted/60 px-3 py-1 text-meta text-foreground/70 hover:bg-accent/60 transition-colors cursor-pointer disabled:opacity-50"
          :disabled="loadingMore"
          @click="emit('older')"
        >
          {{ loadingMore ? t('common.loading') : olderLabel }}
        </button>
      </div>
      <StreamLog
        :entries="entries"
        :running="running"
        :awaiting-input="awaitingInput"
        :render-text="renderText"
        :file-matcher="fileMatcher"
        :can-edit-messages="canEditMessages"
        :reset-key="resetKey"
        :status-tokens="statusTokens"
        motion
        @open-file="(p, l) => emit('open-file', p, l)"
        @edit-message="(text, images) => emit('edit-message', text, images)"
        @open-url="(u) => emit('open-url', u)"
      />
      <!-- Newer records below the loaded window (only after a jump into the
           middle of the log). Scrolling down loads them too. -->
      <div v-if="hasNewer" class="mt-3 flex justify-center">
        <button
          type="button"
          class="rounded-full border border-border bg-muted/60 px-3 py-1 text-meta text-foreground/70 hover:bg-accent/60 transition-colors cursor-pointer disabled:opacity-50"
          :disabled="loadingMore"
          @click="emit('newer')"
        >
          {{ loadingMore ? t('common.loading') : newerLabel }}
        </button>
      </div>
    </template>
    <template v-else>
      <div
        v-file-links="fileMatcher"
        v-mermaid
        v-copy-code
        v-html="legacyHtml"
        class="markdown-output text-sm leading-relaxed text-foreground"
        @click="emit('prose-click', $event)"
      />
      <div v-if="legacyCursor" class="text-success animate-pulse mt-1 select-none font-mono text-xs">▌</div>
    </template>
  </div>
</template>
