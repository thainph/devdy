<script setup lang="ts">
/**
 * The session screen of the desktop-browser layout (mockup D2): the desktop
 * RunView's shared leaves (src/components/run/*) over the web run source
 * (../sources/run.ts). History | transcript | side-panel strip, the composer
 * with the context meter, and — while split — the run's prompt docked in place
 * of the composer (the corner stack skips it, PermissionCorner).
 *
 * Left out on purpose (the remote protocol has no action for them): open in VS
 * Code / Finder / terminal, project settings, linked todos / notes, the account
 * summary, the full output of a truncated Bash result, the Worker panel's bulk
 * engine / model / account and its pre-launch launch limit (a new session's
 * first turn carries no worker cap). The Messages panel lists the prompts of
 * the loaded transcript (the Host sends no whole-session prompt index).
 */
import { computed, markRaw, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Cpu, FilePen, FileText, MessageSquare, MoreHorizontal, Network, Plus, Search, SquareTerminal, Terminal, Trash2 } from 'lucide-vue-next'
import { Button, DropdownItem, DropdownMenu } from '@/components/ui'
import RunHeader from '@/components/run/RunHeader.vue'
import RunHistoryRail from '@/components/run/RunHistoryRail.vue'
import RunTitlebar from '@/components/run/RunTitlebar.vue'
import RunConversation from '@/components/run/RunConversation.vue'
import RunLatestButton from '@/components/run/RunLatestButton.vue'
import RunDock from '@/components/run/RunDock.vue'
import RunComposer, { type RunSelectOption } from '@/components/run/RunComposer.vue'
import RunContextMeter from '@/components/run/RunContextMeter.vue'
import RunAttentionBanner from '@/components/RunAttentionBanner.vue'
import SidePanelStrip from '@/components/sidePanels/SidePanelStrip.vue'
import FilesSidePanel from '@/components/sidePanels/FilesSidePanel.vue'
import BashSidePanel from '@/components/sidePanels/BashSidePanel.vue'
import MessagesSidePanel from '@/components/sidePanels/MessagesSidePanel.vue'
import type { SidePanelDef } from '@/components/sidePanels/types'
import { useUILayoutStore } from '@/stores/uiLayout'
import { useTurnNavigator } from '@/composables/useTurnNavigator'
import { usePlatform } from '@/lib/platform'
import { useMarkdown } from '@/lib/markdown'
import { matchProjectFile } from '@/lib/fileLinks'
import { changedFiles } from '@/lib/toolFiles'
import { bashHistory } from '@/lib/bashHistory'
import { combinedModelOptions, effectiveModelOptions, engineForModel, PERMISSION_MODE_OPTIONS } from '@/lib/engineOptions'
import { webProjectRuns, webRunLabel, webRunRow } from '@/lib/remoteDesktop/runRows'
import { SENDABLE_IMAGE_TYPES, wireDecision } from '@/lib/remoteDesktop/runComposer'
import type { RunHistoryDensity } from '@/lib/runViewTypes'
import type { PermissionRequest } from '@/lib/viewTypes'
import type { StreamEntry } from '@/lib/streamEvents'
import { hostHas } from '../../protocol'
import { useControllerSession } from '../../session'
import type { PaneEmits, PaneProps } from '../panes'
import { registerRunPane, runPaneRunIds } from '../runPanes'
import { createRunSource } from '../sources/run'
import { createWorkerSource } from '../sources/workers'
import { useSurfaceRouter } from '../surfaceRouter'
import { useWebComposer } from '../useWebComposer'
import WebFileViewer from '../WebFileViewer.vue'
import WebWorkerSidePanel from './WebWorkerSidePanel.vue'
import WebSessionMenu from '../WebSessionMenu.vue'
import { useRailMenu } from '../railMenu'

const props = defineProps<PaneProps>()
const emit = defineEmits<PaneEmits>()

const { t } = useI18n()
const session = useControllerSession()
const router = useSurfaceRouter()
const platform = usePlatform()
const uiLayout = useUILayoutStore()
const st = session.runStore.state
const { renderText, loadMarkdown } = useMarkdown()
onMounted(loadMarkdown)

// ── what the pane shows ──────────────────────────────────────────────────────
const runId = computed(() => (props.surface.kind === 'project' || props.surface.kind === 'run' ? props.surface.runId : null))
const projectId = computed<string | null>(() => {
  const s = props.surface
  if (s.kind === 'project') return s.projectId
  if (s.kind !== 'run') return null
  const own = st.runList.find((r) => r.id === s.runId)
  if (own) return own.project_id
  const parent = session.conductorStore.state.parentOf[s.runId]
  return (parent && st.runList.find((r) => r.id === parent)?.project_id) || null
})
const project = computed(() => st.projectList.find((p) => p.id === projectId.value) ?? null)
const projectName = computed(
  () => project.value?.name ?? st.runList.find((r) => r.project_id === projectId.value)?.project_name ?? null,
)
const active = computed(() => props.focused || !router.isSplit.value)

function show(id: string | null, inProject?: string | null): void {
  if (props.surface.kind === 'run' && id) {
    router.open({ kind: 'run', runId: id }, props.pane)
    return
  }
  const pid = inProject || projectId.value
  if (pid) router.open({ kind: 'project', projectId: pid, runId: id }, props.pane)
  else if (id) emit('open-session', id)
}

const source = createRunSource(session, {
  runId,
  projectId,
  active,
  onStarted: (id) => show(id),
  onLeft: (id) => {
    // Stop streaming a run nothing shows any more (its prompts still arrive).
    if (!runPaneRunIds().includes(id) && session.conn.value?.isActive) session.conn.value.closeRun(id)
  },
})

const offPane = registerRunPane({
  runId: () => runId.value,
  markSeen: () => source.markSeen(),
  composer: () => ({
    engine: source.selection.value.engine,
    model: source.selection.value.model,
    permissionMode: source.selection.value.permissionMode,
    running: source.running.value,
  }),
})
onBeforeUnmount(() => {
  offPane()
  source.dispose()
})

const has = (f: Parameters<typeof hostHas>[1]) => hostHas(session.hostFeatures.value, f)

// ── size: History docks beside the chat from 640px of pane width ─────────────
const NARROW_BODY_PX = 640
const rootEl = ref<HTMLElement | null>(null)
const rootWidth = ref(0)
let rootRO: ResizeObserver | null = null
onMounted(() => {
  if (!rootEl.value || typeof ResizeObserver === 'undefined') return
  rootRO = new ResizeObserver(([e]) => (rootWidth.value = Math.round(e.contentRect.width)))
  rootRO.observe(rootEl.value)
})
onBeforeUnmount(() => rootRO?.disconnect())
const bodyNarrow = computed(() => rootWidth.value > 0 && rootWidth.value < NARROW_BODY_PX)
// Narrow, or in Focus mode: History floats over the chat, opened from the title bar.
const historyOverlay = ref(false)
watch(bodyNarrow, () => (historyOverlay.value = false))
const historyUndocked = computed(() => bodyNarrow.value || uiLayout.focusMode)
const historyVisible = computed(() => (historyUndocked.value ? historyOverlay.value : true))
const historyFloating = historyUndocked
function toggleHistory(): void {
  historyOverlay.value = !historyOverlay.value
}
watch(runId, () => (historyOverlay.value = false))

// ── History rail ────────────────────────────────────────────────────────────
const leftTab = ref<'session' | 'files'>('session')
const search = ref('')
const nowTick = ref(Date.now())
const clock = setInterval(() => (nowTick.value = Date.now()), 30_000)
onBeforeUnmount(() => clearInterval(clock))
const density = computed<RunHistoryDensity>(() => uiLayout.listDensity as RunHistoryDensity)
const projectRuns = computed(() => (projectId.value ? webProjectRuns(st.runList, projectId.value, '', t) : []))
const rows = computed(() => {
  const pid = projectId.value
  if (!pid) return []
  const ctx = {
    t,
    now: nowTick.value,
    selectedId: runId.value,
    hasSeenState: has('seen'),
    pendingTool: (id: string) => st.pendingByRun[id]?.tool_name ?? null,
  }
  return webProjectRuns(st.runList, pid, search.value, t).map((r) => webRunRow(r, ctx))
})
const waitingCount = computed(() => projectRuns.value.filter((r) => st.pendingByRun[r.id]).length)

// The rail rows' (and worker rows') session menu, inline rename, ⋯ Clear all.
const rail = useRailMenu(session, {
  projectId,
  rows,
  open: (id, pid) => show(id, pid),
  onDeleted: (id) => {
    if (id === runId.value) show(null)
  },
})
const anyWaiting = computed(() => waitingCount.value > 0)

// Files tab: the project's files as the Host lists them.
const fileFilter = ref('')
const shownFiles = computed(() => {
  const q = fileFilter.value.trim().toLowerCase()
  const all = source.projectFiles.value
  return (q ? all.filter((p) => p.toLowerCase().includes(q)) : all).slice(0, 500)
})
watch(leftTab, (tab) => {
  if (tab === 'files') source.requestFiles()
})

// ── conversation ─────────────────────────────────────────────────────────────
const title = computed(() => {
  const id = runId.value
  if (!id) return null
  const row = st.runList.find((r) => r.id === id)
  return row ? webRunLabel(row, t) : source.title.value
})
// The store's own (shallow-reactive) array: StreamLog follows it as it grows.
const logEntries = computed(() => source.entries.value as StreamEntry[])
const projectFileSet = computed(() => new Set(source.projectFiles.value))
const fileMatcher = computed(() => {
  const set = projectFileSet.value
  return (raw: string): string | null => matchProjectFile(raw, set)
})

const viewer = ref<{ path: string; line: number | null } | null>(null)
function openFile(path: string, line?: number | null): void {
  if (!has('file_read') || !runId.value) return
  viewer.value = { path, line: line ?? null }
}

const convRef = ref<InstanceType<typeof RunConversation> | null>(null)
const scroller = computed(() => convRef.value?.el ?? null)
const stickToBottom = ref(true)
// Older entries landing above: keep the reader where they were.
let anchor: { height: number; top: number } | null = null

function scrollToBottom(): void {
  const el = scroller.value
  if (el) el.scrollTop = el.scrollHeight
}
function onScroll(): void {
  const el = scroller.value
  if (!el) return
  stickToBottom.value = el.scrollHeight - el.scrollTop - el.clientHeight < 80
}
function loadOlder(): void {
  const el = scroller.value
  if (el) anchor = { height: el.scrollHeight, top: el.scrollTop }
  source.loadOlder()
}
function pinToBottom(): void {
  stickToBottom.value = true
  void nextTick(() => {
    scrollToBottom()
    requestAnimationFrame(scrollToBottom)
  })
}
watch(
  () => source.entries.value.length,
  (len, prev) => {
    const el = scroller.value
    if (anchor && el) {
      const a = anchor
      anchor = null
      void nextTick(() => (el.scrollTop = el.scrollHeight - a.height + a.top))
      return
    }
    if (len > (prev ?? 0) && source.entries.value[len - 1]?.kind === 'user') return pinToBottom()
    if (stickToBottom.value) void nextTick(scrollToBottom)
  },
)
watch(runId, pinToBottom)
watch(
  () => source.entries.value,
  (next, prev) => {
    if (!prev?.length && next.length) pinToBottom()
  },
)
let contentRO: ResizeObserver | null = null
watch(scroller, (el) => {
  contentRO?.disconnect()
  contentRO = null
  if (!el || typeof ResizeObserver === 'undefined') return
  contentRO = new ResizeObserver(() => {
    if (stickToBottom.value) scrollToBottom()
  })
  for (const child of Array.from(el.children)) contentRO.observe(child)
  contentRO.observe(el)
})
onBeforeUnmount(() => contentRO?.disconnect())

// ── prompts: docked here while split, else in the corner stack ───────────────
const pending = computed<PermissionRequest | null>(() => source.permissionQueue.value[0] ?? null)
const docked = computed(() => (router.isSplit.value ? pending.value : null))
const dockRef = ref<InstanceType<typeof RunDock> | null>(null)
watch(
  () => docked.value?.request_id ?? null,
  (id, prev) => {
    if (!id || id === prev) return
    const el = document.activeElement as HTMLElement | null
    const typing = !!el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.isContentEditable)
    if (!typing) void nextTick(() => dockRef.value?.focus())
  },
)
function onDockDecide(decision: 'allow' | 'deny', remember: boolean): void {
  const req = docked.value
  if (req) source.respond(req, wireDecision(decision, remember))
}
function onDockAnswer(answers: Record<string, string>): void {
  const req = docked.value
  if (req) source.respond(req, 'allow_once', answers)
}

// ── composer ─────────────────────────────────────────────────────────────────
const composerRef = ref<InstanceType<typeof RunComposer> | null>(null)
const fileInput = ref<HTMLInputElement | null>(null)
const draftKey = computed(() => `remote:${runId.value ?? `new:${projectId.value ?? ''}`}`)
const composer = useWebComposer({
  source,
  draftKey,
  textarea: () => composerRef.value?.textareaEl ?? null,
  notice: (msg) => (st.notice = msg),
})
composer.bindSettingsRoot(() => composerRef.value?.settingsRoot ?? null)

const status = computed(() => source.status.value ?? (runId.value ? '' : 'fetched'))
const running = computed(() => source.running.value)
const placeholder = computed(() =>
  !runId.value
    ? t('remoteRun.placeholder.new')
    : running.value
      ? t('remoteRun.placeholder.running')
      : t('remoteRun.placeholder.idle'),
)
const sendLabel = computed(() => {
  if (source.sending.value) return t('run.sendLabelSending')
  if (running.value) return t('run.sendLabelSend')
  if (!runId.value || status.value === 'fetched') return t('run.sendLabelRun')
  return t('run.sendLabelResume')
})
const primaryDisabled = computed(() => {
  if (source.sending.value) return true
  // An issue / PR run not started yet runs on its default prompt.
  if (runId.value && status.value === 'fetched') return false
  return !composer.hasContent.value
})
function send(): void {
  if (primaryDisabled.value) return
  void composer.submit()
}

const modelOptions = computed<RunSelectOption[]>(() =>
  combinedModelOptions({
    claude: effectiveModelOptions('claude', st.discoveredModels),
    codex: effectiveModelOptions('codex', st.discoveredModels),
    defaultLabel: t('run.modelDefault'),
    claudeLabel: 'Claude',
    codexLabel: 'Codex',
  }),
)
const engine = computed(() => engineForModel(source.selection.value.model, modelOptions.value) || source.selection.value.engine || 'claude')
const engineLabel = computed(() => (engine.value === 'codex' ? 'Codex' : 'Claude'))
const modelLabel = computed(() => {
  const m = source.selection.value.model
  return m ? (modelOptions.value.find((o) => !o.header && o.value === m)?.label ?? m) : ''
})
const showAccountSelect = computed(
  () => engine.value === 'claude' && (source.accountChoices.value.length > 0 || !!source.selection.value.claudeAccountId),
)
const accountOptions = computed<RunSelectOption[]>(() => {
  const choices = source.accountChoices.value
  const current = source.selection.value.claudeAccountId
  const opts: RunSelectOption[] = choices.map((a) => ({ value: a.id, label: a.label + (a.email ? ` · ${a.email}` : '') }))
  if (current && !opts.some((o) => o.value === current)) opts.unshift({ value: current, label: current })
  const def = choices.find((a) => a.isDefault)
  opts.unshift({
    value: '',
    label: def ? t('controller.composer.claudeAccountDefaultWith', { account: def.label }) : t('controller.composer.globalClaudeAccount'),
  })
  return opts
})
const permissionMode = computed({
  get: () => source.selection.value.permissionMode,
  set: (v: string) => source.select({ permissionMode: v }),
})
function onModelSelect(value: string): void {
  source.select({ engine: engineForModel(value, modelOptions.value), model: value })
}

function onComposerKeydown(e: KeyboardEvent): void {
  composer.onKeydown(e, send)
}
function onPickFiles(): void {
  fileInput.value?.click()
}
function onFileInput(e: Event): void {
  const input = e.target as HTMLInputElement
  composer.addFiles(input.files)
  input.value = ''
}
// Drag & drop of files onto the pane. dragenter / dragleave fire for every
// child crossed, so a depth counter (not `.self`) tells when the drag left.
// While a prompt is docked the composer is hidden: nothing to drop into.
const dragging = ref(false)
let dragDepth = 0
const canDrop = computed(() => !!projectId.value && !docked.value)
function isFileDrag(e: DragEvent): boolean {
  return !!e.dataTransfer && Array.from(e.dataTransfer.types).includes('Files')
}
function onDragEnter(e: DragEvent): void {
  if (!isFileDrag(e) || !canDrop.value) return
  dragDepth++
  dragging.value = true
}
function onDragLeave(e: DragEvent): void {
  if (!isFileDrag(e) || !dragDepth) return
  dragDepth--
  if (!dragDepth) dragging.value = false
}
function onDrop(e: DragEvent): void {
  dragDepth = 0
  dragging.value = false
  if (!canDrop.value) return
  if (e.dataTransfer?.files.length) composer.addFiles(e.dataTransfer.files)
}
watch(canDrop, (ok) => {
  if (!ok) {
    dragDepth = 0
    dragging.value = false
  }
})

// ── side panels: workers (the wire's conductor list), then messages, changed
// files and Bash commands from the transcript ────────────────────────────────
const workers = createWorkerSource(session, { runId })
/** Open a worker (or back to its conductor) in this pane: a worker of another
 * project opens under that project, as the desktop routes it. */
function openWorker(id: string): void {
  if (!id) return
  const own = session.conductorStore.worker(id)?.project_id ?? st.runList.find((r) => r.id === id)?.project_id
  show(id, own ?? null)
}
function stopWorker(id: string): void {
  const conductor = workers.anchorId.value
  if (!conductor) return
  void session.conductorStore.cancel(conductor, id).then((ok) => {
    if (!ok) st.notice = session.friendlyNotice(session.conductorStore.state.error ?? 'rejected')
  })
}

// Messages: the prompts of the loaded transcript, as landmarks to jump to.
const { turns: promptTurns, scrollToTurn, activeEntryIndex } = useTurnNavigator(scroller, logEntries)
const navTurns = computed(() =>
  promptTurns.value.map((turn) => {
    const e = logEntries.value[turn.entryIndex]
    return { label: turn.label, ts: e?.kind === 'user' ? e.ts : undefined }
  }),
)
const activeTurnSeq = ref(-1)
function activeSeq(): number {
  const at = activeEntryIndex()
  return promptTurns.value.findIndex((turn) => turn.entryIndex === at)
}
function refreshActiveTurn(): void {
  activeTurnSeq.value = activeSeq()
}
function jumpToTurn(seq: number, smooth = false): void {
  const turn = promptTurns.value[seq]
  if (!turn) return
  scrollToTurn(turn.entryIndex, smooth)
  // Off the bottom now: the next streamed chunk must not pull the reader back.
  const el = scroller.value
  if (el) stickToBottom.value = el.scrollHeight - el.scrollTop - el.clientHeight < 80
  activeTurnSeq.value = seq
}
const showTurnNav = computed(() => navTurns.value.length > 1 && !!scroller.value)
function prevTurn(): void {
  const cur = activeSeq()
  if (cur > 0) jumpToTurn(cur - 1)
}
function nextTurn(): void {
  const cur = activeSeq()
  if (cur + 1 < navTurns.value.length) jumpToTurn(cur + 1)
}
// ⌘/Ctrl+⌥+↑/↓ steps between prompts, as on the desktop.
function onTurnNavKey(e: KeyboardEvent): void {
  if (!(e.metaKey || e.ctrlKey) || !e.altKey) return
  if (e.key !== 'ArrowUp' && e.key !== 'ArrowDown') return
  if (!showTurnNav.value) return
  e.preventDefault()
  if (e.key === 'ArrowUp') prevTurn()
  else nextTurn()
}

const WORKER_PANEL = markRaw(WebWorkerSidePanel)
const MESSAGES_PANEL = markRaw(MessagesSidePanel)
const FILES_PANEL = markRaw(FilesSidePanel)
const BASH_PANEL = markRaw(BashSidePanel)
const sideOverlay = ref<string | null>(null)
watch(bodyNarrow, () => (sideOverlay.value = null))
const sidePanels = computed<SidePanelDef[]>(() => {
  const entries = source.entries.value
  const files = changedFiles(entries)
  const bash = bashHistory(entries)
  const panels: SidePanelDef[] = []
  if (workers.show.value) {
    const items = workers.items.value
    panels.push({
      id: 'workers',
      labelKey: 'sidePanels.workers.name',
      icon: Network,
      count: items.length,
      alert: workers.failed.value,
      component: WORKER_PANEL,
      props: {
        items,
        activeWorkerId: runId.value,
        conductorRunId: workers.anchorId.value,
        density: uiLayout.listDensity,
        cap: workers.cap.value,
        savingCap: workers.savingCap.value,
        stopping: session.conductorStore.state.busy,
        sharedMenu: rail.api.hasMenu.value,
      },
      on: {
        openSession: openWorker,
        backToConductor: () => openWorker(workers.anchorId.value ?? ''),
        stepCap: workers.stepCap,
        stop: stopWorker,
        menu: (id: string, e: MouseEvent) => {
          const w = items.find((x) => x.id === id)
          if (w) rail.onWorkerMenu(w, e)
        },
      },
    })
  }
  const turns = navTurns.value
  panels.push({
    id: 'messages',
    labelKey: 'sidePanels.messages.name',
    icon: MessageSquare,
    count: turns.length,
    component: MESSAGES_PANEL,
    props: {
      turns,
      activeSeq: activeTurnSeq.value,
      canPrev: showTurnNav.value && activeTurnSeq.value > 0,
      canNext: showTurnNav.value && activeTurnSeq.value + 1 < turns.length,
      session: title.value,
    },
    on: {
      jump: (seq: number) => jumpToTurn(seq, true),
      prev: prevTurn,
      next: nextTurn,
    },
  })
  panels.push(
    {
      id: 'files',
      labelKey: 'sidePanels.files.name',
      icon: FilePen,
      count: files.length,
      component: FILES_PANEL,
      props: { files, session: title.value },
      on: { openFile: (path: string) => openFile(path) },
    },
    {
      id: 'bash',
      labelKey: 'sidePanels.bash.name',
      icon: SquareTerminal,
      count: bash.length,
      alert: bash.some((c) => c.status === 'failed'),
      component: BASH_PANEL,
      props: { commands: bash, runId: runId.value, persisted: false },
      on: { openFile: (path: string, line: number) => openFile(path, line) },
    },
  )
  return panels
})
// Before the user ever picks a panel, Worker opens for a session with workers.
const sidePanelOpenId = computed<string | null>(() => {
  let id: string | null
  if (bodyNarrow.value) id = sideOverlay.value
  else {
    const chosen = uiLayout.sidePanel
    if (chosen === undefined) id = workers.show.value && workers.items.value.length > 0 ? 'workers' : null
    else id = chosen === 'none' ? null : chosen
  }
  return id && sidePanels.value.some((p) => p.id === id) ? id : null
})

// Keep the Messages highlight on the prompt in view: on open, when the prompt
// list changes, and once scrolling settles.
watch(
  () => [sidePanelOpenId.value === 'messages', navTurns.value.length, scroller.value] as const,
  async ([open]) => {
    if (!open) return
    await nextTick()
    refreshActiveTurn()
  },
)
let turnScrollTimer: ReturnType<typeof setTimeout> | null = null
function onTurnScrollSettle(): void {
  if (sidePanelOpenId.value !== 'messages') return
  if (turnScrollTimer) clearTimeout(turnScrollTimer)
  turnScrollTimer = setTimeout(() => {
    turnScrollTimer = null
    refreshActiveTurn()
  }, 150)
}
watch(
  scroller,
  (el, prev) => {
    prev?.removeEventListener('scroll', onTurnScrollSettle)
    el?.addEventListener('scroll', onTurnScrollSettle, { passive: true })
  },
  { immediate: true },
)
onBeforeUnmount(() => {
  scroller.value?.removeEventListener('scroll', onTurnScrollSettle)
  if (turnScrollTimer) clearTimeout(turnScrollTimer)
})
function setSidePanel(id: string | null): void {
  if (bodyNarrow.value) sideOverlay.value = id
  else uiLayout.setSidePanel(id)
}

function newSession(): void {
  show(null)
  void nextTick(() => composerRef.value?.textareaEl?.focus())
}
</script>

<template>
  <div
    ref="rootEl"
    class="run-pane @container/run flex h-full min-w-0 flex-col overflow-hidden"
    data-pane-key="run"
    @dragenter="onDragEnter"
    @dragover.prevent
    @dragleave="onDragLeave"
    @drop.prevent="onDrop"
    @keydown="onTurnNavKey"
  >
    <RunHeader
      :project-name="projectName"
      :can-open-in="false"
      :show-settings="false"
      :focus-mode="uiLayout.focusMode"
      @toggle-focus="uiLayout.toggleFocus()"
    />

    <div class="run-body relative flex flex-1 overflow-hidden">
      <div
        v-if="historyVisible && projectId"
        class="run-history w-72 max-w-[85%] shrink-0 border-r border-border/60 flex flex-col overflow-hidden"
        :class="historyFloating ? 'is-floating absolute inset-y-0 left-0 z-30 bg-card shadow-2xl shadow-black/20' : 'bg-card/20'"
        @keydown.esc="historyOverlay = false"
      >
        <RunHistoryRail
          v-model:tab="leftTab"
          :rows="rows"
          :density="density"
          v-model:rename-draft="rail.renameDraft.value"
          :total="projectRuns.length"
          :selected-id="runId"
          :menu-run-id="rail.menuRunId.value"
          :renaming-id="rail.renamingId.value"
          :rename-input-ref="rail.renameInputRef"
          @select="show"
          @menu="rail.onRowMenu"
          @rename-commit="rail.commitRename"
          @rename-cancel="rail.cancelRename"
        >
          <template #head>
            <div class="flex items-center gap-2 px-3 pt-2.5 pb-1.5">
              <span class="text-sm font-semibold">{{ t('remoteRun.history') }}</span>
              <span class="text-meta tabular-nums text-muted-foreground">{{ rows.length }}</span>
              <span
                v-if="waitingCount"
                class="h-5 shrink-0 rounded-full bg-warning/15 px-2 text-meta font-semibold leading-5 tabular-nums text-warning"
              >{{ t('remoteRun.waiting', { n: waitingCount }) }}</span>
              <DropdownMenu v-if="rail.api.hasMenu.value" class="ml-auto">
                <template #trigger>
                  <Button variant="ghost" size="icon-sm" :title="t('listPane.more')" :aria-label="t('listPane.more')">
                    <MoreHorizontal class="h-3.5 w-3.5" :stroke-width="1.75" />
                  </Button>
                </template>
                <DropdownItem
                  variant="destructive"
                  :disabled="rail.clearingAll.value || projectRuns.length === 0"
                  :title="t('run.clearAllRunsTitle')"
                  @click="rail.clearAll"
                >
                  <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
                  {{ rail.clearingAll.value ? t('run.clearing') : t('run.clearAll') }}
                </DropdownItem>
              </DropdownMenu>
              <Button
                :class="!rail.api.hasMenu.value && 'ml-auto'"
                size="sm"
                :title="t('remoteRun.newSessionTitle')"
                @click="newSession"
              >
                <Plus class="h-3.5 w-3.5" :stroke-width="2" />
                {{ t('remoteRun.newSession') }}
              </Button>
            </div>
            <label class="mx-2.5 mb-2 flex h-8 items-center gap-2 rounded-md border border-border bg-background px-2.5 text-xs focus-within:ring-1 focus-within:ring-ring">
              <Search class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
              <input
                v-model="search"
                type="search"
                class="min-w-0 flex-1 bg-transparent outline-none placeholder:text-muted-foreground"
                :placeholder="t('remoteRun.search')"
                :aria-label="t('remoteRun.searchLabel')"
              />
            </label>
          </template>
          <template #files>
            <div v-show="leftTab === 'files'" class="flex min-h-0 flex-1 flex-col">
              <label class="m-2.5 flex h-8 items-center gap-2 rounded-md border border-border bg-background px-2.5 text-xs focus-within:ring-1 focus-within:ring-ring">
                <Search class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
                <input
                  v-model="fileFilter"
                  type="search"
                  class="min-w-0 flex-1 bg-transparent outline-none placeholder:text-muted-foreground"
                  :placeholder="t('remoteRun.files.filter')"
                  :aria-label="t('remoteRun.files.filterLabel')"
                />
              </label>
              <p v-if="!runId" class="px-4 py-6 text-center text-xs text-muted-foreground">{{ t('remoteRun.files.noRun') }}</p>
              <p v-else-if="!shownFiles.length" class="px-4 py-6 text-center text-xs text-muted-foreground">{{ t('remoteRun.files.empty') }}</p>
              <ul v-else class="min-h-0 flex-1 overflow-auto pb-2 text-xs">
                <li v-for="path in shownFiles" :key="path">
                  <button
                    type="button"
                    class="flex w-full min-w-0 items-center gap-2 px-3 py-1 text-left font-mono hover:bg-accent/40 disabled:cursor-default"
                    :disabled="!has('file_read')"
                    :title="path"
                    @click="openFile(path)"
                  >
                    <FileText class="h-3.5 w-3.5 shrink-0 opacity-60" :stroke-width="1.75" />
                    <span class="truncate">{{ path }}</span>
                  </button>
                </li>
              </ul>
            </div>
          </template>
        </RunHistoryRail>
      </div>

      <div class="run-main flex-1 min-w-0 flex flex-col overflow-hidden bg-background">
        <div class="run-column relative flex flex-1 min-h-0 min-w-0 flex-col overflow-hidden bg-background">
          <RunTitlebar
            :title="title"
            :history-toggle="historyUndocked && !!projectId"
            :history-open="historyOverlay"
            :any-waiting="anyWaiting"
            @toggle-history="toggleHistory"
          />
          <RunConversation
            v-if="runId"
            ref="convRef"
            :entries="logEntries"
            :running="running"
            :awaiting-input="!!pending"
            :render-text="renderText"
            :file-matcher="fileMatcher"
            :can-edit-messages="!docked"
            :loading="source.historyLoading.value"
            :loading-text="t('controller.session.loadingHistory')"
            has-stream
            :has-older="source.hasOlder.value"
            :loading-more="source.loadingOlder.value"
            :older-label="t('controller.session.loadOlder')"
            @scroll="onScroll"
            @older="loadOlder"
            @open-file="openFile"
            @open-url="platform.openExternal"
            @edit-message="(text) => composer.setText(text)"
          />
          <div v-else class="flex flex-1 items-center justify-center p-6">
            <div class="max-w-xs text-center">
              <MessageSquare class="mx-auto mb-4 h-10 w-10 text-foreground/20" :stroke-width="1" />
              <p class="mb-1.5 text-sm font-medium text-foreground/70">
                {{ projectId ? t('remoteRun.noSession.title') : t('remoteRun.noProject.title') }}
              </p>
              <p class="text-xs leading-relaxed text-subtle-foreground">
                {{ projectId ? t('remoteRun.noSession.body') : t('remoteRun.noProject.body') }}
              </p>
            </div>
          </div>
          <RunLatestButton v-if="runId && !stickToBottom && source.entries.value.length" @click="pinToBottom" />
        </div>

        <RunDock
          v-if="docked"
          ref="dockRef"
          :request="docked"
          :render-text="renderText"
          :allow-always="source.allowAlways(docked)"
          @decide="onDockDecide"
          @answer="onDockAnswer"
        />
        <RunComposer
          v-else-if="projectId"
          ref="composerRef"
          v-model="composer.text.value"
          v-model:slash-index="composer.slashIndex.value"
          v-model:mention-index="composer.mentionIndex.value"
          v-model:permission-mode="permissionMode"
          :placeholder="placeholder"
          :sending="source.sending.value"
          :status="status"
          :chat-eligible="true"
          :send-label="sendLabel"
          :send-is-run="sendLabel === t('run.sendLabelRun')"
          :primary-disabled="primaryDisabled"
          can-attach
          :dragging="dragging"
          :expanded="composer.expanded.value"
          :slash-open="composer.slashOpen.value"
          :slash-items="composer.slashItems.value"
          :mention-open="composer.mentionOpen.value"
          :mention-items="composer.mentionItems.value"
          :images="composer.images.value"
          :files="composer.files.value"
          :engine-icon="engine === 'codex' ? Terminal : Cpu"
          :engine-label="engineLabel"
          :model-label="modelLabel"
          :settings-title="t('run.runSettingsTitle', { engine: engineLabel })"
          :settings-open="composer.settingsOpen.value"
          :model="source.selection.value.model"
          :model-options="modelOptions"
          :show-account-select="showAccountSelect"
          :account="source.selection.value.claudeAccountId"
          :account-options="accountOptions"
          :account-disabled="running"
          :permission-options="PERMISSION_MODE_OPTIONS"
          @keydown="onComposerKeydown"
          @input="composer.detect"
          @paste="composer.onPaste"
          @blur="composer.closePalettes"
          @select-slash="composer.selectSlash"
          @select-mention="composer.selectMention"
          @remove-image="composer.removeImage"
          @remove-file="composer.removeFile"
          @attach="onPickFiles"
          @toggle-expand="composer.toggleExpand"
          @toggle-settings="composer.settingsOpen.value = !composer.settingsOpen.value"
          @close-settings="composer.settingsOpen.value = false"
          @select-model="onModelSelect"
          @select-account="(v) => source.select({ claudeAccountId: v })"
          @cancel="source.cancel"
          @primary="send"
        >
          <template #banner>
            <RunAttentionBanner
              v-if="running && source.attention.value.length"
              :notices="[...source.attention.value]"
              @stop="source.cancel"
            />
          </template>
          <template #usage>
            <RunContextMeter
              :tokens="source.contextTokens.value"
              :model="source.contextModel.value"
              :rate-limit="source.rateLimit.value"
              @compact="composer.setText('/compact')"
            />
          </template>
        </RunComposer>
        <input
          ref="fileInput"
          type="file"
          multiple
          :accept="SENDABLE_IMAGE_TYPES.join(',')"
          class="hidden"
          :aria-label="t('remoteRun.attach.label')"
          @change="onFileInput"
        />
      </div>

      <SidePanelStrip
        v-if="runId"
        :panels="sidePanels"
        :open-id="sidePanelOpenId"
        :floating="bodyNarrow"
        @update:open-id="setSidePanel"
      />
    </div>

    <WebFileViewer :target="viewer" :read="session.fileStore.read" @close="viewer = null" />
    <WebSessionMenu
      :open="rail.menu.value.open"
      :x="rail.menu.value.x"
      :y="rail.menu.value.y"
      :target="rail.menu.value.target"
      :api="rail.api"
      :rename-inline="!rail.menu.value.worker"
      @close="rail.close"
      @open="rail.onOpen"
      @rename="rail.startRename"
      @changed="workers.show.value && workers.anchorId.value && session.conductorStore.list(workers.anchorId.value)"
      @deleted="rail.onDeleted"
    />
  </div>
</template>
