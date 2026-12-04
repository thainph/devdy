/**
 * The web RunPane's session rail menu, as the desktop RunView's History rail:
 * a row's right-click (or the Menu key / Shift+F10) opens the shared session
 * menu, Rename edits the row in place, and the rail's ⋯ menu clears the
 * project's stopped, unprotected sessions. The Worker panel's rows use the
 * same menu (rename there asks in a dialog, as on the desktop).
 */
import { computed, nextTick, ref, type ComponentPublicInstance, type Ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'
import type { RunHistoryRowView } from '@/lib/runViewTypes'
import { targetFromRunInfo, targetFromWorker, type WebRunTarget } from '@/lib/remoteDesktop/runMenuTarget'
import { webRunLabel } from '@/lib/remoteDesktop/runRows'
import type { ControllerSession } from '../session'
import { createRunMenuApi, menuPoint, RunMenuError } from './runMenu'

export interface RailMenuOptions {
  projectId: Readonly<Ref<string | null>>
  rows: Readonly<Ref<readonly RunHistoryRowView[]>>
  /** Open a run in this pane (in `projectId` when given). */
  open: (runId: string, projectId: string | null) => void
  /** The run on screen was deleted: leave it. */
  onDeleted: (runId: string) => void
}

export function useRailMenu(session: ControllerSession, opts: RailMenuOptions) {
  const { t } = useI18n()
  const { confirm } = useConfirm()
  const { toast } = useToast()
  const st = session.runStore.state
  const api = createRunMenuApi(session)

  const menu = ref<{ open: boolean; x: number; y: number; target: WebRunTarget | null; worker: boolean }>({
    open: false,
    x: 0,
    y: 0,
    target: null,
    worker: false,
  })
  /** The run whose menu is open (its row stays highlighted). */
  const menuRunId = computed(() => (menu.value.open && !menu.value.worker ? (menu.value.target?.runId ?? null) : null))

  function onRowMenu(runId: string, e: MouseEvent): void {
    if (!api.canAct.value) return
    const run = st.runList.find((r) => r.id === runId)
    if (!run) return
    const unread = opts.rows.value.find((r) => r.id === runId)?.unread ?? false
    menu.value = { open: true, ...menuPoint(e), target: targetFromRunInfo(run, webRunLabel(run, t), unread), worker: false }
  }

  function onWorkerMenu(
    worker: { id: string; title: string | null; status: string },
    e: MouseEvent,
  ): void {
    if (!api.canAct.value) return
    const run = st.runList.find((r) => r.id === worker.id) ?? null
    const name = worker.title?.trim() || t('run.labelSession')
    menu.value = { open: true, ...menuPoint(e), target: targetFromWorker(worker, name, run), worker: true }
  }

  function close(): void {
    menu.value = { ...menu.value, open: false }
  }

  function onOpen(target: WebRunTarget): void {
    opts.open(target.runId, target.projectId)
  }

  // ── Inline rename (rail rows) ───────────────────────────────────────────────
  const renamingId = ref<string | null>(null)
  const renameDraft = ref('')
  let renameInput: HTMLInputElement | null = null
  function renameInputRef(el: Element | ComponentPublicInstance | null): void {
    renameInput = (el as HTMLInputElement | null) ?? null
  }
  function startRename(target: WebRunTarget): void {
    renamingId.value = target.runId
    renameDraft.value = target.title ?? target.name
    void nextTick(() => {
      renameInput?.focus()
      renameInput?.select()
    })
  }
  function cancelRename(): void {
    renamingId.value = null
    renameDraft.value = ''
  }
  async function commitRename(runId: string): Promise<void> {
    if (renamingId.value !== runId) return
    const title = renameDraft.value.trim()
    cancelRename()
    const run = st.runList.find((r) => r.id === runId)
    if (run && title === (run.title ?? '')) return
    try {
      await api.rename(runId, title)
      toast.success(t('run.runRenamed'))
    } catch (e) {
      toast.error(session.friendlyNotice(e instanceof RunMenuError ? e.reason : String(e)))
    }
  }

  // ── ⋯ Clear all ─────────────────────────────────────────────────────────────
  const clearingAll = ref(false)
  async function clearAll(): Promise<void> {
    const pid = opts.projectId.value
    if (!pid || clearingAll.value) return
    const ok = await confirm({
      title: t('run.deleteAllRunsTitle'),
      message: t('run.deleteAllRunsMessage'),
      confirmLabel: t('run.deleteAll'),
    })
    if (!ok) return
    clearingAll.value = true
    try {
      await api.clearAll(pid)
      toast.success(t('run.allRunsDeleted'))
    } catch (e) {
      toast.error(session.friendlyNotice(e instanceof RunMenuError ? e.reason : String(e)))
    } finally {
      clearingAll.value = false
    }
  }

  return {
    api,
    menu,
    menuRunId,
    onRowMenu,
    onWorkerMenu,
    close,
    onOpen,
    renamingId,
    renameDraft,
    renameInputRef,
    startRename,
    cancelRename,
    commitRename,
    clearingAll,
    clearAll,
    onDeleted: (runId: string) => opts.onDeleted(runId),
  }
}
