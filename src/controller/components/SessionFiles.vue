<script setup lang="ts">
/**
 * Files of the Remote Control session on screen: the "N files changed" chip
 * (from the stream's write tool calls), the {@link ChangedFilesSheet} it
 * opens, and the {@link FileViewerSheet} for any file opened from the stream.
 * State lives in the injected file store (see `fileStore.ts`); without one this
 * renders nothing.
 */
import { computed, inject, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { FileDiff } from 'lucide-vue-next'
import type { StreamEntry } from '@/lib/streamEvents'
import { changeTotals, sessionChanges } from '@/lib/sessionChanges'
import { memoOnTools } from '@/lib/entryCache'
import { FILE_STORE_KEY } from '../fileStore'
import ChangedFilesSheet from './ChangedFilesSheet.vue'
import FileViewerSheet from './FileViewerSheet.vue'

const props = defineProps<{
  runKey: string | null
  entries: StreamEntry[]
  renderText: (md: string) => string
  /** Keep the sheets but hide the chip (folded into the session's chip row). */
  hideChip?: boolean
}>()

const { t } = useI18n()
const files = inject(FILE_STORE_KEY, null)

// Re-derived only when a tool entry changed (not per streamed text delta);
// each edit's line diff is itself computed once (see `sessionChanges`).
const changesOf = memoOnTools(sessionChanges)
const changes = computed(() => changesOf(props.entries))
const totals = computed(() => changeTotals(changes.value))
const canOpen = computed(() => !!files?.enabled())

// The project file list is what makes paths in the stream tappable.
watch(
  () => [props.runKey, canOpen.value] as const,
  ([key, can]) => {
    if (key && can) files?.requestFiles()
  },
  { immediate: true },
)
// Another run's sheets make no sense on this one.
watch(
  () => props.runKey,
  () => {
    if (!files) return
    files.state.changesOpen = false
    files.closeViewer()
  },
)

function openFromList(path: string): void {
  files?.open(path)
}
</script>

<template>
  <template v-if="files">
    <button
      v-if="changes.length && !hideChip"
      type="button"
      class="shrink-0 mx-3 mb-1.5 flex items-center gap-2 rounded-lg border border-border bg-card px-2.5 py-1.5 text-left text-xs shadow-sm hover:bg-accent transition-colors cursor-pointer"
      @click="files.state.changesOpen = true"
    >
      <FileDiff class="h-3.5 w-3.5 shrink-0 text-info" :stroke-width="1.75" />
      <span class="font-mono font-semibold text-info shrink-0">{{ t('controllerFiles.chipLabel') }}</span>
      <span class="min-w-0 flex-1 truncate text-foreground/80">{{ t('controllerFiles.chip', changes.length) }}</span>
      <span class="shrink-0 font-mono tabular-nums">
        <span class="text-success">+{{ totals.added }}</span>
        <span class="ml-1 text-destructive">−{{ totals.removed }}</span>
      </span>
    </button>

    <ChangedFilesSheet
      v-if="files.state.changesOpen"
      :changes="changes"
      :can-open="canOpen"
      @close="files.state.changesOpen = false"
      @open="openFromList"
    />
    <FileViewerSheet
      v-if="files.state.viewer"
      :path="files.state.viewer.path"
      :line="files.state.viewer.line"
      :read="files.read"
      :render-text="renderText"
      @close="files.closeViewer()"
    />
  </template>
</template>
