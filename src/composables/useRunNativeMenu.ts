// The native menu (lib/appMenu): File → New Session and the Session menu
// (Stop, Approve / Deny, Pop out, Copy ID, Reveal log) for the run on screen.
import { computed, onActivated, onBeforeUnmount, onMounted, ref, watch, type Ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { revealItemInDir } from '@tauri-apps/plugin-opener'
import { registerMenuAction } from '@/lib/appMenu'
import { IS_SESSION_WINDOW } from '@/lib/windowMode'
import { useRunsStore } from '@/stores/runs'
import { useWorkspaceTabsStore } from '@/stores/workspaceTabs'
import type { useRunDock } from '@/composables/useRunDock'
import { useToast } from '@/composables/useToast'

export function useRunNativeMenu(deps: {
  rootEl: Readonly<Ref<HTMLElement | null>>
  currentRunId: Readonly<Ref<string | null>>
  currentStatus: Readonly<Ref<string>>
  runDock: ReturnType<typeof useRunDock>
  handleNewSession: () => Promise<void>
  handleCancel: () => Promise<void>
  popoutSession: (runId: string) => Promise<void>
}) {
  const { rootEl, currentRunId, currentStatus, handleNewSession, handleCancel, popoutSession } = deps
  const { perms, isSplit, viewActive } = deps.runDock
  // A session pop-out never serves the menu (it acts on the main window).
  const isSessionWindow = IS_SESSION_WINDOW
  const { t } = useI18n()
  const { toast } = useToast()
  const runsStore = useRunsStore()
  const tabsStore = useWorkspaceTabsStore()

  // ── Native menu: File → New Session and the Session menu (lib/appMenu) ──────
  // Only the RunView the user is looking at serves them: not a kept-alive hidden
  // tab, not the unfocused half of a split, not a session pop-out (the menu acts
  // on the main window). Each Session item is bound only while it applies, which
  // is what greys it out in the menu.
  const myPane = ref<string | null>(null)
  function readPane() {
    myPane.value = rootEl.value?.closest('[data-pane]')?.getAttribute('data-pane') ?? null
  }
  onMounted(readPane)
  onActivated(readPane)
  const ownsMenu = computed(
    () => !isSessionWindow && viewActive.value && (!isSplit.value || !myPane.value || myPane.value === tabsStore.focusedPane),
  )
  /** The head request a menu Approve / Deny would answer (questions need the prompt). */
  const menuPermission = computed(() => {
    const id = currentRunId.value
    const head = id ? perms.headOf(id) : null
    return id && head && head.tool_name !== 'AskUserQuestion' ? { runId: id, requestId: head.request_id } : null
  })
  async function revealRunLog(runId: string) {
    try {
      const path = await runsStore.getRunLogPath(runId)
      if (!path) { toast.info(t('run.noLogFileYet')); return }
      await revealItemInDir(path)
    } catch (e) {
      toast.error(String(e))
    }
  }
  // Handlers read the state when invoked; only the SET of applicable ids drives
  // the (re)binding, so streaming output doesn't churn the menu.
  const MENU_HANDLERS: Record<string, () => void> = {
    // File → New Session in this project, over App.vue's project-picker fallback.
    'file.newSession': () => void handleNewSession(),
    'session.stop': () => void handleCancel(),
    'session.approve': () => answerFromMenu('allow'),
    'session.deny': () => answerFromMenu('deny'),
    'session.popOut': () => { if (currentRunId.value) void popoutSession(currentRunId.value) },
    'session.copyId': () => {
      const id = currentRunId.value
      if (!id) return
      navigator.clipboard.writeText(id).then(
        () => toast.success(t('run.sessionIdCopied')),
        (e) => toast.error(String(e)),
      )
    },
    'session.revealLog': () => { if (currentRunId.value) void revealRunLog(currentRunId.value) },
  }
  function answerFromMenu(decision: 'allow' | 'deny') {
    const p = menuPermission.value
    if (p) void perms.decide(p.runId, p.requestId, decision, false)
  }
  const menuIds = computed(() => {
    if (!ownsMenu.value) return ''
    const ids = ['file.newSession']
    if (currentRunId.value) {
      if (currentStatus.value === 'running') ids.push('session.stop')
      if (menuPermission.value) ids.push('session.approve', 'session.deny')
      ids.push('session.popOut', 'session.copyId', 'session.revealLog')
    }
    return ids.join(' ')
  })
  let unbindMenu: (() => void)[] = []
  watch(
    menuIds,
    (ids) => {
      unbindMenu.forEach((off) => off())
      unbindMenu = ids ? ids.split(' ').map((id) => registerMenuAction(id, MENU_HANDLERS[id])) : []
    },
    { immediate: true },
  )
  onBeforeUnmount(() => {
    unbindMenu.forEach((off) => off())
    unbindMenu = []
  })
}
