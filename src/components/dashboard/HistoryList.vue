<script setup lang="ts">
// The desktop Dashboard's History: the shared HistoryPanel over the Tauri
// commands (`list_run_history`, `mark_all_runs_seen`, `mark_runs_unread`,
// `runs:list_changed`), with the shared session menu (`SessionMenu`) on a
// row's right-click. The Remote Control web Dashboard renders the same panel
// over its Host actions instead.
import { ref } from 'vue'
import { listen } from '@tauri-apps/api/event'
import { invoke } from '@/lib/tauri'
import { CMD_RUN_HISTORY, historyTitle, type HistoryRun } from '@/lib/runHistory'
import type { HistorySource } from '@/lib/ports/history'
import { useI18n } from 'vue-i18n'
import HistoryPanel from './HistoryPanel.vue'
import SessionMenu, { menuPoint, type SessionMenuTarget } from './SessionMenu.vue'

defineProps<{
  now: number
  /** Runs this window saw finish and nobody opened here: a change means "re-read". */
  liveUnread: ReadonlySet<string>
}>()
const emit = defineEmits<{ open: [run: HistoryRun, where: 'window' | 'main'] }>()
const { t } = useI18n()

const source: HistorySource = {
  fetchPage: ({ query, unreadOnly, before, limit }) =>
    invoke<HistoryRun[]>(CMD_RUN_HISTORY, {
      query,
      unreadOnly,
      beforeAt: before?.lastActivityAt ?? null,
      beforeId: before?.runId ?? null,
      limit,
    }),
  markAllSeen: (query) => invoke<string[]>('mark_all_runs_seen', { query }),
  markUnread: async (runIds) => {
    await invoke('mark_runs_unread', { runIds })
  },
  onChanged: (cb) => listen('runs:list_changed', cb),
}

const panel = ref<InstanceType<typeof HistoryPanel> | null>(null)

// ── Menu (right-click) ───────────────────────────────────────────────────────
const menu = ref<{ open: boolean; x: number; y: number; target: SessionMenuTarget | null }>({ open: false, x: 0, y: 0, target: null })
function openMenu(r: HistoryRun, e: MouseEvent, unread: boolean | null) {
  menu.value = {
    open: true,
    ...menuPoint(e),
    target: {
      runId: r.runId,
      projectId: r.projectId,
      name: historyTitle(r) ?? t('dashboard.untitled'),
      runType: r.runType,
      refNumber: r.refNumber,
      repoPath: r.repoPath,
      repoProvider: r.repoProvider,
      title: historyTitle(r),
      pinned: r.pinned,
      protected: r.protected,
      live: r.status === 'running',
      deletable: r.status !== 'running',
      unread,
    },
  }
}
function closeMenu() {
  menu.value = { ...menu.value, open: false }
}

defineExpose({ focusSearch: () => panel.value?.focusSearch() })
</script>

<template>
  <HistoryPanel
    ref="panel"
    :now="now"
    :live-unread="liveUnread"
    :source="source"
    :menu-run-id="menu.open ? (menu.target?.runId ?? null) : null"
    @open="(r, where) => emit('open', r, where)"
    @menu="openMenu"
  />
  <SessionMenu
    :open="menu.open"
    :x="menu.x"
    :y="menu.y"
    :target="menu.target"
    @close="closeMenu"
    @open-run="(s, where) => panel?.openRun(s.runId, where)"
    @read="(s, unread) => panel?.markOne(s.runId, unread)"
    @changed="panel?.refresh()"
    @deleted="(id) => panel?.remove(id)"
  />
</template>
