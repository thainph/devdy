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
import { Cpu, FilePen, FileText, MessageSquare, MoreHorizontal, Network, Plus, RotateCcw, Search, SquareTerminal, Terminal, Trash2 } from 'lucide-vue-next'
import { Button, DropdownItem, DropdownMenu, Modal } from '@/components/ui'
import RunHeader from '@/components/run/RunHeader.vue'
import RunHistoryRail from '@/components/run/RunHistoryRail.vue'
import RunTitlebar from '@/components/run/RunTitlebar.vue'
import RunConversation from '@/components/run/RunConversation.vue'
import RunLatestButton from '@/components/run/RunLatestButton.vue'
import RunDock from '@/components/run/RunDock.vue'
import RunComposer, { type RunSelectOption } from '@/components/run/RunComposer.vue'
import RunContextMeter from '@/components/run/RunContextMeter.vue'
import RunAttentionBanner from '@/components/RunAttentionBanner.vue'
import SavedPromptPicker from '@/components/SavedPromptPicker.vue'
import CapturePickerMenu from '@/components/CapturePickerMenu.vue'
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
import { runOverBudget, SENDABLE_IMAGE_TYPES, wireDecision } from '@/lib/remoteDesktop/runComposer'
import { formatTokensShort, resolveContextLimit } from '@/lib/contextLimits'
import { contextPercent, contextTone } from '@/lib/controllerSessionStatus'
import { useConfirm } from '@/composables/useConfirm'
import QuotaIndicator from '../../components/QuotaIndicator.vue'
import type { RunHistoryDensity } from '@/lib/runViewTypes'
import type { PermissionRequest } from '@/lib/viewTypes'
import type { StreamEntry } from '@/lib/streamEvents'
import { handoffRunCmd, hostHas, listSavedPromptsCmd, runUploadFileCmd } from '../../protocol'
import { useControllerSession } from '../../session'
import type { PaneEmits, PaneProps } from '../panes'
import { registerRunPane, runPaneRunIds } from '../runPanes'
import { createCaptureSource } from '../sources/capture'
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
  upload: (name, data) => (has('file_upload') ? uploadFile(name, data) : undefined),
})
/** A non-image file goes to the Host first (host feature `file_upload`): its
 * path there is attached as the desktop attaches a file. */
function uploadFile(name: string, data: string): Promise<string | null> {
  const target = runId.value ? { runId: runId.value } : projectId.value ? { projectId: projectId.value } : null
  if (!target) return Promise.resolve(null)
  const msgId =
    typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
      ? crypto.randomUUID()
      : `${Date.now()}-${Math.random().toString(36).slice(2)}`
  return new Promise((resolve) => {
    const sent = session.send(runUploadFileCmd(target, name, data, msgId), (ok, reason, _run, path) => {
      if (ok && path) return resolve(path)
      st.notice = t('remoteRun.attach.uploadFailed', { name, error: session.friendlyNotice(reason ?? 'rejected') })
      resolve(null)
    })
    if (!sent) {
      st.notice = t('controller.app.notConnected')
      resolve(null)
    }
  })
}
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
  if (source.sending.value || composer.uploading.value > 0) return true
  // An issue / PR run not started yet runs on its default prompt.
  if (runId.value && status.value === 'fetched') return false
  return !composer.hasContent.value
})
const { confirm } = useConfirm()
/** The desktop's `preflightBudget`, from the quota the Host pushed: the
 * override flag to send (false = under budget), or null when the user declined.
 * An older Host can't take an override: it refuses on its own. */
async function preflightBudget(runEngine = engine.value): Promise<boolean | null> {
  if (!has('budget_override')) return false
  const over = runOverBudget(session.quotaCtx.accounts.value, runEngine, source.selection.value.claudeAccountId)
  if (!over) return false
  const proceed = await confirm({
    title: t('run.budgetExceededTitle'),
    message: t('run.budgetConfirmMessage'),
    confirmLabel: t('run.continue'),
    variant: 'primary',
  })
  return proceed ? true : null
}
let submitting = false
async function send(): Promise<void> {
  if (primaryDisabled.value || submitting) return
  submitting = true
  try {
    const override = await preflightBudget()
    if (override === null) return
    await composer.submit({ overrideBudget: override })
  } finally {
    submitting = false
  }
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
// The pane the user works in drives the quota: its engine marks the account in
// use, and the quota sheet shows its context window on top (as the phone's
// status line does).
let offQuotaEngine: (() => void) | null = null
watch(
  active,
  (on) => {
    offQuotaEngine?.()
    offQuotaEngine = on ? session.setQuotaEngine(() => (runId.value ? engine.value : null)) : null
  },
  { immediate: true },
)
const contextInfo = computed(() => {
  const tokens = source.contextTokens.value
  if (!runId.value || tokens <= 0) return null
  const limit = resolveContextLimit(source.contextModel.value, null)
  const pct = contextPercent(tokens, limit)
  return { used: formatTokensShort(tokens), limit: formatTokensShort(limit), pct, tone: contextTone(pct) }
})
watch(
  [active, contextInfo] as const,
  ([on, info]) => {
    if (on) session.quotaCtx.sessionContext.value = info
  },
  { immediate: true },
)
onBeforeUnmount(() => {
  offQuotaEngine?.()
  if (active.value) session.quotaCtx.sessionContext.value = null
})

// Picking a model drives the engine. Switching engine mid-conversation asks
// first (the desktop's handoff dialog): carry the context over to a new run on
// the other engine (`handoff_run`), or start a fresh session on it.
const runEngine = computed(() => st.runList.find((r) => r.id === runId.value)?.engine || source.selection.value.engine || '')
const handoffTarget = ref<string | null>(null)
const pendingEngineModel = ref<string | null>(null)
const handingOff = ref(false)
function onModelSelect(value: string): void {
  const next = engineForModel(value, modelOptions.value)
  const hasConversation = !!runId.value && status.value !== 'fetched' && source.entries.value.length > 0
  if (has('handoff') && hasConversation && next && runEngine.value && next !== runEngine.value) {
    pendingEngineModel.value = value
    composer.settingsOpen.value = false
    handoffTarget.value = next
    return
  }
  source.select({ engine: next, model: value })
}
function closeHandoffDialog(): void {
  if (handingOff.value) return
  handoffTarget.value = null
  pendingEngineModel.value = null
}
/** Resolves once the run is no longer running (false after `ms`). */
function stopped(ms: number): Promise<boolean> {
  if (!running.value) return Promise.resolve(true)
  return new Promise((resolve) => {
    const timer = setTimeout(() => {
      off()
      resolve(false)
    }, ms)
    const off = watch(running, (r) => {
      if (r) return
      clearTimeout(timer)
      off()
      resolve(true)
    })
  })
}
async function doHandoff(target: string): Promise<void> {
  const id = runId.value
  if (!id || handingOff.value) return
  handingOff.value = true
  try {
    // A live session can't be handed over: stop it first, as the desktop does.
    if (running.value) {
      source.cancel()
      if (!(await stopped(15_000))) {
        st.notice = t('run.handoffFailed', { error: session.friendlyNotice('run_active') })
        return
      }
    }
    const override = await preflightBudget(target)
    if (override === null) return
    // The Host builds the transcript from the whole run log, then starts the
    // new run with this seed ({engine} / {path} filled in there).
    const seed = t('run.handoffSeed', { engine: '{engine}', path: '{path}' })
    const cmd = handoffRunCmd(id, target, seed, {
      model: pendingEngineModel.value || undefined,
      permissionMode: source.selection.value.permissionMode || undefined,
      overrideBudget: override,
    })
    const newRunId = await new Promise<string | null>((resolve) => {
      const sent = session.send(cmd, (ok, reason, newId) => {
        if (!ok || !newId) st.notice = t('run.handoffFailed', { error: session.friendlyNotice(reason ?? 'rejected') })
        resolve(ok ? (newId ?? null) : null)
      })
      if (!sent) {
        st.notice = t('controller.app.notConnected')
        resolve(null)
      }
    })
    if (!newRunId) return
    session.refreshRuns()
    show(newRunId)
  } finally {
    handingOff.value = false
    handoffTarget.value = null
    pendingEngineModel.value = null
  }
}
function startNewEngineSession(target: string): void {
  const model = pendingEngineModel.value ?? ''
  // Focus first: the dialog then leaves it there instead of handing it back.
  composerRef.value?.textareaEl?.focus()
  handoffTarget.value = null
  pendingEngineModel.value = null
  show(null)
  // The new-session composer takes the picked engine / model.
  void nextTick(() => source.select({ engine: target, model }))
}

// The saved prompt library (Settings → Prompt Templates on the Host); asked
// for again on every show so an edit on the desktop is picked up.
onMounted(() => {
  if (session.conn.value?.isActive) session.send(listSavedPromptsCmd())
})

// Slack threads / notes / todos: the picker inserts a reference and links the
// item to this session (best effort: the reference is in already), as the
// desktop's CapturePicker + linkPicked.
const capture = createCaptureSource(session, { runId })
function onCaptureOpen(open: boolean): void {
  if (open) capture.refresh()
}
function linkPicked(target: { kind: 'slack' | 'note' | 'todo'; id: string }): void {
  void capture.link(target.kind, target.id).then((code) => {
    if (code) st.notice = t('sessionLink.pickerLinkFailed', { error: session.friendlyNotice(code) })
  })
}

// "Edit & resend" on a past message: its text and images go back in the
// composer to be sent as a new message. An unsent draft is only replaced after
// asking, as on the desktop.
async function editAndResend(text: string, images: { media_type: string; data: string }[]): Promise<void> {
  if (
    composer.hasDraft.value &&
    !(await confirm({
      title: t('run.replaceDraftTitle'),
      message: t('run.replaceDraftMessage'),
      confirmLabel: t('run.replaceDraftConfirm'),
      variant: 'primary',
    }))
  ) {
    return
  }
  composer.replaceDraft(text, images)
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
            @edit-message="editAndResend"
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
          <template #tools>
            <SavedPromptPicker
              v-if="st.savedPrompts.length"
              :prompts="st.savedPrompts"
              :disabled="source.sending.value"
              @insert="(p) => composer.insertBlock(p.body)"
            />
            <CapturePickerMenu
              v-if="capture.available.value"
              :threads="capture.threads.value"
              :notes="capture.notes.value"
              :todos="capture.todos.value"
              :project-id="projectId"
              :disabled="source.sending.value"
              @update:open="onCaptureOpen"
              @insert="composer.insertBlock"
              @picked="linkPicked"
            />
          </template>
          <template #usage>
            <RunContextMeter
              :tokens="source.contextTokens.value"
              :model="source.contextModel.value"
              :rate-limit="source.rateLimit.value"
              @compact="composer.setText('/compact')"
            />
            <span v-if="source.contextTokens.value > 0 && session.quotaCtx.hasData.value" class="shrink-0 text-2xs text-subtle-foreground">·</span>
            <QuotaIndicator variant="strip" />
          </template>
        </RunComposer>
        <input
          ref="fileInput"
          type="file"
          multiple
          :accept="has('file_upload') ? undefined : SENDABLE_IMAGE_TYPES.join(',')"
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

    <!-- Engine-switch dialog: new session vs. continue (carry context) -->
    <Modal :open="!!handoffTarget" size="sm" :closable="!handingOff" @close="closeHandoffDialog">
      <template #header>
        <Cpu class="h-4 w-4 text-primary shrink-0" :stroke-width="2" />
        <h3 class="text-sm font-semibold flex-1">
          {{ t('run.switchTo') }} <span class="font-mono">{{ handoffTarget }}</span>
        </h3>
      </template>
      <div class="px-4 py-3 text-xs text-foreground/80 space-y-1.5">
        <p>
          {{ t('run.handoffIntro') }}
          <span class="font-mono">{{ runEngine || t('run.currentEngine') }}</span>.
          {{ t('run.handoffQuestion') }}
        </p>
        <ul class="list-disc pl-4 text-subtle-foreground space-y-0.5">
          <li>{{ t('run.handoffContinueBullet', { engine: handoffTarget }) }}</li>
          <li>{{ t('run.handoffNewBullet') }}</li>
        </ul>
      </div>
      <template #footer>
        <Button variant="outline" :disabled="handingOff" @click="startNewEngineSession(handoffTarget!)">
          {{ t('run.startNewSession') }}
        </Button>
        <Button :disabled="handingOff" @click="doHandoff(handoffTarget!)">
          <RotateCcw v-if="handingOff" class="h-3.5 w-3.5 animate-spin" :stroke-width="2" />
          {{ handingOff ? t('run.loadingContext') : t('run.continueCurrentSession') }}
        </Button>
      </template>
    </Modal>
  </div>
</template>
