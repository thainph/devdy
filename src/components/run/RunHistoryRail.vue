<script setup lang="ts">
// The session screen's left rail: a Session | Files tab switcher, the History
// list (the container fills its head — title, search, menus — through the
// `head` slot) and the Files tab (`files` slot). The rail's own frame (width,
// floating overlay) stays with the container, which measures it.
import { computed, ref, type ComponentPublicInstance } from 'vue'
import { useI18n } from 'vue-i18n'
import { FolderTree, MessageSquare, Pin } from 'lucide-vue-next'
import { useDragSort } from '@/composables/useDragSort'
import RunHistoryRow from './RunHistoryRow.vue'
import type { RunHistoryDensity, RunHistoryRowView } from './types'

const props = defineProps<{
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
  /**
   * Group the rows under Pinned / Recent heads and let them be dragged: within
   * the pinned group to reorder it, an unpinned row into it to pin it there, a
   * pinned row below it to unpin it (emits `pin-move`). Off on surfaces that
   * can't persist the order (the web rail).
   */
  sortable?: boolean
}>()

const tab = defineModel<'session' | 'files'>('tab', { required: true })
const renameDraft = defineModel<string>('renameDraft', { default: '' })

const emit = defineEmits<{
  select: [runId: string]
  menu: [runId: string, e: MouseEvent]
  'rename-commit': [runId: string]
  'rename-cancel': []
  /**
   * A drag ended: `runId` should be pinned at `index` among the OTHER pinned
   * rows on screen (0 = first, their count = last), or unpinned (`index` null).
   */
  'pin-move': [runId: string, index: number | null]
}>()

const { t } = useI18n()

/** The scrolling list (the container scrolls the open session into view). */
const listEl = ref<HTMLDivElement | null>(null)
defineExpose({ listEl })

/** Pinned rows lead the list (the store sorts them first). */
const pinnedCount = computed(() => {
  let n = 0
  while (n < props.rows.length && props.rows[n].pinned) n++
  return n
})
const grouped = computed(() => !!props.sortable && pinnedCount.value > 0)

const drag = useDragSort({
  container: listEl,
  itemSelector: '[data-drag-index]',
  onDrop(from, to) {
    const row = props.rows[from]
    if (!row) return
    // `to` is the row's slot in the final list. Slots 0..pinnedCount-1 are the
    // pinned group (the other pinned rows, plus this one when it was pinned),
    // so landing there pins / moves it; a pinned row landing below unpins.
    // Moving inside Recent does nothing: activity orders that group.
    const inPinned = to < pinnedCount.value
    if (inPinned) emit('pin-move', row.id, to)
    else if (row.pinned) emit('pin-move', row.id, null)
  },
})

function onRowPointerDown(index: number, e: PointerEvent) {
  if (!props.sortable || !pinnedCount.value || props.renamingId) return
  if ((e.target as HTMLElement | null)?.closest('input, textarea')) return
  drag.start(index, e)
}

function onRowSelect(id: string) {
  // The click that ends a drag is not a selection.
  if (drag.clickWasDrag()) return
  emit('select', id)
}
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
      <template v-for="(row, index) in rows" v-else :key="row.id">
        <div v-if="grouped && index === 0" class="run-history-group flex items-center gap-1.5 px-3 pt-2 pb-1 text-2xs font-semibold text-muted-foreground">
          <Pin class="h-3 w-3" :stroke-width="2" />
          {{ t('run.historyPinnedGroup') }}
        </div>
        <div
          v-if="grouped && index === pinnedCount"
          class="run-history-group border-t border-border/40 px-3 pt-2 pb-1 text-2xs font-semibold text-muted-foreground"
        >
          {{ t('run.historyRecentGroup') }}
        </div>
        <RunHistoryRow
          v-model:rename-draft="renameDraft"
          :data-drag-index="sortable ? index : undefined"
          :style="sortable ? drag.itemStyle(index) : undefined"
          :class="{ 'shadow-md bg-card': drag.dragFrom.value === index }"
          :row="row"
          :density="density"
          :selected="selectedId === row.id"
          :menu-open="menuRunId === row.id"
          :renaming="renamingId === row.id"
          :rename-input-ref="renameInputRef"
          :grip="sortable"
          @pointerdown="onRowPointerDown(index, $event)"
          @select="onRowSelect(row.id)"
          @menu="emit('menu', row.id, $event)"
          @rename-commit="emit('rename-commit', row.id)"
          @rename-cancel="emit('rename-cancel')"
        />
      </template>
    </div>
  </div>

  <!-- Files tab. -->
  <slot name="files" />
</template>
