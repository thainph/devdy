<script setup lang="ts">
// The session screen's left rail: a Session | Files tab switcher, the History
// list (the container fills its head — title, search, menus — through the
// `head` slot) and the Files tab (`files` slot). The rail's own frame (width,
// floating overlay) stays with the container, which measures it.
import { ref, type ComponentPublicInstance } from 'vue'
import { useI18n } from 'vue-i18n'
import { FolderTree, MessageSquare } from 'lucide-vue-next'
import RunHistoryRow from './RunHistoryRow.vue'
import type { RunHistoryDensity, RunHistoryRowView } from './types'

defineProps<{
  rows: readonly RunHistoryRowView[]
  density: RunHistoryDensity
  /** The run list is loading (first fetch). */
  loading?: boolean
  /** Sessions before search / filters: 0 shows "No sessions yet". */
  total: number
  selectedId: string | null
  /** Run whose right-click menu is open. */
  menuRunId?: string | null
  /** Run being renamed inline. */
  renamingId?: string | null
  renameInputRef?: (el: Element | ComponentPublicInstance | null) => void
}>()

const tab = defineModel<'session' | 'files'>('tab', { required: true })
const renameDraft = defineModel<string>('renameDraft', { default: '' })

const emit = defineEmits<{
  select: [runId: string]
  menu: [runId: string, e: MouseEvent]
  'rename-commit': [runId: string]
  'rename-cancel': []
}>()

const { t } = useI18n()

/** The scrolling list (the container scrolls the open session into view). */
const listEl = ref<HTMLDivElement | null>(null)
defineExpose({ listEl })
</script>

<template>
  <!-- Rail tab switcher: Session (controls + history) vs Files (tree). -->
  <div class="run-history-tabs flex shrink-0 border-b border-border/60 text-xs font-medium">
    <button
      class="flex-1 flex items-center justify-center gap-1.5 py-2 transition-colors cursor-pointer"
      :class="tab === 'session' ? 'is-active text-foreground border-b-2 border-primary' : 'text-muted-foreground hover:text-foreground'"
      @click="tab = 'session'"
    >
      <MessageSquare class="h-3.5 w-3.5" :stroke-width="2" />
      {{ t('run.session') }}
    </button>
    <button
      class="flex-1 flex items-center justify-center gap-1.5 py-2 transition-colors cursor-pointer"
      :class="tab === 'files' ? 'is-active text-foreground border-b-2 border-primary' : 'text-muted-foreground hover:text-foreground'"
      @click="tab = 'files'"
    >
      <FolderTree class="h-3.5 w-3.5" :stroke-width="2" />
      {{ t('run.files') }}
    </button>
  </div>

  <!-- Session tab: the list head (pinned) and the rows (the only part that scrolls). -->
  <div v-show="tab === 'session'" class="flex-1 min-h-0 flex flex-col">
    <div class="run-history-head relative shrink-0 border-b border-border/40">
      <slot name="head" />
    </div>
    <div ref="listEl" class="run-history-list flex-1 min-h-0 overflow-auto">
      <div v-if="loading" class="px-4 py-3 text-xs text-muted-foreground">{{ t('common.loading') }}</div>
      <div v-else-if="total === 0" class="px-4 py-6 text-center text-xs text-muted-foreground">
        {{ t('run.noSessionsYet') }}
      </div>
      <div v-else-if="rows.length === 0" class="px-4 py-6 text-center text-xs text-muted-foreground">
        {{ t('run.noMatchingSessions') }}
      </div>
      <RunHistoryRow
        v-for="row in rows"
        v-else
        :key="row.id"
        v-model:rename-draft="renameDraft"
        :row="row"
        :density="density"
        :selected="selectedId === row.id"
        :menu-open="menuRunId === row.id"
        :renaming="renamingId === row.id"
        :rename-input-ref="renameInputRef"
        @select="emit('select', row.id)"
        @menu="emit('menu', row.id, $event)"
        @rename-commit="emit('rename-commit', row.id)"
        @rename-cancel="emit('rename-cancel')"
      />
    </div>
  </div>

  <!-- Files tab. -->
  <slot name="files" />
</template>
