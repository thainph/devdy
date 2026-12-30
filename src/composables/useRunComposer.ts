// The run view's composer: the unsent draft (text, pasted images, dragged-in
// files) kept per session, auto-resize / expand, @-mention file autocomplete,
// the slash-command palette, saved prompts / capture references, the primary
// action (Send / Run / Resume) and sending a follow-up.
import { computed, nextTick, onBeforeUnmount, ref, watch, type Ref, type ShallowRef } from 'vue'
import { useI18n } from 'vue-i18n'
import { open as openFileDialog } from '@tauri-apps/plugin-dialog'
import { invoke } from '@/lib/tauri'
import { useRunsStore, type ProjectEntry, type RunRecord } from '@/stores/runs'
import { useLiveRunsStore } from '@/stores/liveRuns'
import { useChatDraftsStore } from '@/stores/chatDrafts'
import { useAppSettingsStore } from '@/stores/appSettings'
import type { RunTranscript } from '@/lib/runTranscript'
import type { ImageAttachment } from '@/lib/streamEvents'
import { type SavedPrompt, parseSavedPrompts } from '@/lib/savedPrompts'
import { linkTargetRun, type LinkTarget } from '@/lib/sessionLinks'
import { insertAtCaret } from '@/lib/insertAtCaret'
import { topKByScore } from '@/lib/topK'
import { composeFilePrompt } from '@/lib/remoteDesktop/runComposer'
import { scoreMention } from '@/lib/runViewHelpers'
import { ComposerPrewarm } from '@/lib/composerPrewarm'
import type { useFollowAfterSend } from '@/composables/useFollowAfterSend'
import type { useRunLauncher } from '@/composables/useRunLauncher'
import type { useRunProjectFiles } from '@/composables/useRunProjectFiles'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'

export function useRunComposer(deps: {
  projectId: Readonly<Ref<string>>
  currentRunId: Readonly<Ref<string | null>>
  currentRun: Readonly<Ref<RunRecord | undefined>>
  currentStatus: Readonly<Ref<string>>
  currentIsSession: Readonly<Ref<boolean>>
  currentSessionId: Readonly<Ref<string | null>>
  effectiveEngine: Readonly<Ref<string>>
  /** Set while the run's engine is not ready (blocks Send). */
  engineBannerStatus: Readonly<Ref<unknown>>
  codexNotLoggedIn: Readonly<Ref<boolean>>
  permissionMode: Readonly<Ref<string>>
  transcriptRef: ShallowRef<RunTranscript | null>
  tMeta: Readonly<Ref<{ slashCommands?: string[] } | null>>
  follow: ReturnType<typeof useFollowAfterSend>
  scrollOutputToBottom: () => void
  composerEl: Readonly<Ref<HTMLTextAreaElement | null>>
  launcher: ReturnType<typeof useRunLauncher>
  projectFileApi: ReturnType<typeof useRunProjectFiles>
}) {
  const {
    projectId,
    currentRunId,
    currentRun,
    currentStatus,
    currentIsSession,
    currentSessionId,
    effectiveEngine,
    engineBannerStatus,
    codexNotLoggedIn,
    permissionMode,
    transcriptRef,
    tMeta,
    follow,
    scrollOutputToBottom,
    composerEl,
  } = deps
  const { preflightBudget, launchConductor, setLocalRunStatus, reportLocalLine, handleStartRun } = deps.launcher
  const { projectFiles, ensureProjectFiles } = deps.projectFileApi
  const { t } = useI18n()
  const { confirm } = useConfirm()
  const { toast } = useToast()
  const runsStore = useRunsStore()
  const live = useLiveRunsStore()
  const draftsStore = useChatDraftsStore()
  const appSettings = useAppSettingsStore()

  const followUpInput = ref('')
  const sendingFollowUp = ref(false)

  // ── Pasted / attached images in the composer ──────────────────────────────
  interface PendingImage extends ImageAttachment {
    id: string
    url: string // data URL for the thumbnail preview
  }
  const pendingImages = ref<PendingImage[]>([])
  let imageSeq = 0

  const MAX_IMAGE_BYTES = 10 * 1024 * 1024 // ~10MB per image, matches engine limits

  // ── Dragged-in files referenced by path ───────────────────────────────────
  // Non-image files are attached by absolute path (not embedded); the agent opens
  // them via its Read/Edit tools. See SRS FR-002/FR-004.
  interface PendingFile {
    id: string
    name: string
    path: string
  }
  const pendingFiles = ref<PendingFile[]>([])
  let fileSeq = 0
  // Whether an OS file is being dragged over the window (drives the dropzone hint).
  const isDraggingFile = ref(false)

  // ── Draft persistence ─────────────────────────────────────────────────────
  // The composer's unsent draft (text, pasted images and attached files) is kept
  // PER SESSION, keyed by run id: switching between sessions — or leaving the
  // screen and coming back (the run reopens from the route / most-recent) —
  // restores exactly that session's draft instead of a shared, easily-clobbered
  // project-wide one. Mirrored to localStorage so it also survives app reloads.
  // `restoringDraft` guards the persist watcher while we swap a session's draft in.
  let restoringDraft = false

  function restoreDraftFor(runId: string | null) {
    restoringDraft = true
    pendingImages.value = []
    pendingFiles.value = []
    followUpInput.value = ''
    if (runId) {
      const draft = draftsStore.get(runId)
      followUpInput.value = draft.text
      for (const img of draft.images) pushPendingImage(img.media_type, img.data)
      for (const f of draft.files) addPendingFile(f.path)
    }
    nextTick(() => { restoringDraft = false })
  }

  // Load the focused session's draft whenever it changes (initial open, session
  // switch, new session). The persist watcher below then tracks edits for it.
  // The previous session's draft is already in memory; flush its debounced disk
  // write now so a reload right after switching can't lose it.
  watch(currentRunId, (id) => { draftsStore.flush(); restoreDraftFor(id) }, { immediate: true })

  // Shallow sources: the spread getters track the arrays' membership (push /
  // splice / replace) without deep-walking every pending image object.
  watch(
    [followUpInput, () => [...pendingImages.value], () => [...pendingFiles.value]],
    () => {
      if (restoringDraft || !currentRunId.value) return
      draftsStore.set(currentRunId.value, {
        text: followUpInput.value,
        images: pendingImages.value.map(({ media_type, data }) => ({ media_type, data })),
        files: pendingFiles.value.map(({ name, path }) => ({ name, path })),
      })
      typedInRun = true
      updatePrewarm()
    },
  )
  onBeforeUnmount(() => draftsStore.flush())

  // ── Prewarm while typing ──────────────────────────────────────────────────
  // Typing a follow-up to a finished run starts its process in the background
  // (see `composerPrewarm.ts`), so the send doesn't wait for the cold start.
  // Only on the user's own edits: opening a run with a saved draft asks nothing.
  const prewarm = new ComposerPrewarm({
    prewarm: (runId, mode) => runsStore.prewarmRun(runId, mode ?? undefined),
    release: (runId) => runsStore.releasePrewarm(runId),
    setTimer: (fn, ms) => setTimeout(fn, ms),
    clearTimer: (h) => clearTimeout(h as ReturnType<typeof setTimeout>),
  })
  let typedInRun = false
  const prewarmResumable = computed(
    () =>
      !!currentSessionId.value &&
      ['done', 'cancelled', 'failed', 'interrupted'].includes(currentStatus.value) &&
      ['claude', 'codex'].includes(effectiveEngine.value) &&
      !engineBannerStatus.value &&
      !codexNotLoggedIn.value,
  )
  function updatePrewarm() {
    if (!typedInRun) return
    prewarm.update({
      runId: currentRunId.value,
      hasDraft: !!followUpInput.value.trim() || pendingImages.value.length > 0 || pendingFiles.value.length > 0,
      resumable: prewarmResumable.value,
      permissionMode: permissionMode.value || null,
    })
  }
  watch(currentRunId, (_id, prev) => {
    prewarm.left(prev)
    typedInRun = false
  })
  watch([prewarmResumable, permissionMode], () => updatePrewarm())
  onBeforeUnmount(() => prewarm.dispose())

  // Extensions we treat as inline images (base64 + thumbnail). Everything else is
  // attached by path.
  const IMAGE_EXT_RE = /\.(png|jpe?g|gif|webp)$/i

  // Push a raw-base64 image onto the pending strip, rebuilding the data URL used
  // for the thumbnail preview. Shared by paste, file-picker and drag-drop paths.
  function pushPendingImage(media_type: string, data: string) {
    pendingImages.value.push({
      id: `img-${imageSeq++}`,
      media_type,
      data,
      url: `data:${media_type};base64,${data}`,
    })
  }

  // Read a File/Blob into a base64 attachment and add it to the pending strip.
  function addImageFile(file: File | null) {
    if (!file || !file.type.startsWith('image/')) return
    if (file.size > MAX_IMAGE_BYTES) {
      toast.error(t('run.imageTooLarge', { size: MAX_IMAGE_BYTES / 1024 / 1024 }))
      return
    }
    const reader = new FileReader()
    reader.onload = () => {
      const url = String(reader.result || '')
      const comma = url.indexOf(',')
      if (comma < 0) return
      pushPendingImage(file.type, url.slice(comma + 1))
    }
    reader.readAsDataURL(file)
  }

  // Handle a batch of absolute paths from a drag-drop (or the file picker): images
  // are read to base64 through the backend (frontend fs scope can't reach arbitrary
  // paths); other files are attached by reference. An image that can't be inlined
  // (e.g. over the size limit) falls back to a path reference so it isn't lost.
  async function addDroppedPaths(paths: string[]) {
    for (const path of paths) {
      if (IMAGE_EXT_RE.test(path)) {
        try {
          const img = await invoke<{ media_type: string; data: string }>('read_file_base64', { path })
          pushPendingImage(img.media_type, img.data)
        } catch (e) {
          toast.info(t('run.imageAttachedByPath', { error: String(e) }))
          addPendingFile(path)
        }
      } else {
        addPendingFile(path)
      }
    }
  }

  function addPendingFile(path: string) {
    if (pendingFiles.value.some((f) => f.path === path)) return // dedupe (BR-004)
    const name = path.split(/[/\\]/).pop() || path
    pendingFiles.value.push({ id: `file-${fileSeq++}`, name, path })
  }

  function removePendingFile(id: string) {
    pendingFiles.value = pendingFiles.value.filter((f) => f.id !== id)
  }

  // Attach files via the native picker (second entry point alongside drag-drop).
  // Returns absolute paths, consistent with the drag-drop flow.
  async function onPickFiles() {
    const selected = await openFileDialog({ multiple: true, directory: false })
    if (!selected) return
    const paths = Array.isArray(selected) ? selected : [selected]
    await addDroppedPaths(paths)
  }

  function takePendingFilePaths(): string[] {
    const paths = pendingFiles.value.map((f) => f.path)
    pendingFiles.value = []
    return paths
  }

  // Append dropped file references to the outgoing prompt as absolute paths so the
  // agent can Read/Edit them. Literal backticked paths (not `@mentions`) — the
  // sidecar stream mode doesn't expand `@`, and both engines accept absolute paths.
  function composePrompt(text: string, paths: string[]): string {
    return composeFilePrompt(text, paths, t('run.attachFileLabel'))
  }

  // Capture images pasted into the textarea (Cmd+V from a screenshot, etc.).
  function onComposerPaste(e: ClipboardEvent) {
    const items = e.clipboardData?.items
    if (!items) return
    let handled = false
    for (const item of items) {
      if (item.kind === 'file' && item.type.startsWith('image/')) {
        const file = item.getAsFile()
        if (file) { addImageFile(file); handled = true }
      }
    }
    // Only swallow the paste when it actually carried an image, so text pastes
    // (and mixed paste) still land in the textarea.
    if (handled) e.preventDefault()
  }

  function removePendingImage(id: string) {
    pendingImages.value = pendingImages.value.filter((img) => img.id !== id)
  }

  function takePendingImages(): ImageAttachment[] {
    const imgs = pendingImages.value.map(({ media_type, data }) => ({ media_type, data }))
    pendingImages.value = []
    return imgs
  }
  const chatEligible = computed(() => {
    if (!currentRunId.value) return false
    // Both Claude and Codex run through a sidecar now (streaming + permission +
    // multi-turn), so the composer is available for both engines.
    if (currentStatus.value === 'running') return true
    // Allow starting the run with a custom prompt when nothing has run yet.
    if (currentStatus.value === 'fetched') return true
    // Allow resume when this run captured a session id (thread id for Codex).
    if (!currentSessionId.value) return false
    return ['done', 'cancelled', 'failed', 'interrupted'].includes(currentStatus.value)
  })

  const engineLabel = computed(() => currentRun.value?.engine || effectiveEngine.value || t('run.engineFallback'))

  const chatPlaceholder = computed(() => {
    if (currentStatus.value === 'running') {
      return t('run.chatPlaceholderRunning', { engine: engineLabel.value })
    }
    if (currentStatus.value === 'fetched') {
      return currentIsSession.value
        ? t('run.chatPlaceholderFetchedSession')
        : t('run.chatPlaceholderFetchedIssue')
    }
    if (currentSessionId.value) {
      return t('run.chatPlaceholderResume', { engine: engineLabel.value })
    }
    return t('run.chatPlaceholderUnavailable')
  })

  const chatSendLabel = computed(() => {
    if (sendingFollowUp.value) return t('run.sendLabelSending')
    if (currentStatus.value === 'running') return t('run.sendLabelSend')
    if (currentStatus.value === 'fetched') return t('run.sendLabelRun')
    if (!chatEligible.value) return t('run.sendLabelRun')
    return t('run.sendLabelResume')
  })

  // Whether the composer footer should be shown at all — any loaded run, so the
  // engine/model/permission controls and the primary action live in one place.
  const composerVisible = computed(() => !!currentRunId.value)

  // The primary footer button is disabled when there's nothing to do. A default
  // "Run" (fetched record, or a finished run we can't resume) needs no input;
  // sending a follow-up / resuming does.
  const primaryDisabled = computed(() => {
    if (sendingFollowUp.value) return true
    // Block Send when the run's engine is not ready (installing / missing / error).
    if (engineBannerStatus.value) return true
    // Block Send when the Codex account needs login.
    if (codexNotLoggedIn.value) return true
    // A fresh session launches as a conductor, which needs a goal to start.
    if (currentStatus.value === 'fetched' && currentRun.value?.run_type === 'session') {
      return !followUpInput.value.trim() && !pendingImages.value.length && !pendingFiles.value.length
    }
    if (currentStatus.value === 'fetched' || !chatEligible.value) return false
    return !followUpInput.value.trim() && !pendingImages.value.length && !pendingFiles.value.length
  })

  // One entry point for the footer's primary button: cancel while running is a
  // separate button, so here we either send a typed message/resume, or kick off
  // the default-prompt run when nothing was typed.
  function handlePrimaryAction() {
    if (currentStatus.value === 'running') { handleSendFollowUp(); return }
    const hasInput = followUpInput.value.trim().length > 0 || pendingImages.value.length > 0 || pendingFiles.value.length > 0
    if (!hasInput && (currentStatus.value === 'fetched' || !chatEligible.value)) {
      handleStartRun()
      return
    }
    handleSendFollowUp()
  }

  // Send a slash command (e.g. /compact, /clear) as a message. Routes through the
  // normal primary action so it respects running / resume / start state.
  function sendSlashCommand(cmd: string) {
    followUpInput.value = cmd
    handlePrimaryAction()
  }

  // ── Composer auto-resize / expand ─────────────────────────────────────────
  // The composer grows with its content (great for pasted long text) up to a
  // cap, then scrolls internally. "Expanded" raises that cap to most of the
  // viewport so long text is comfortable to read and edit.
  const composerExpanded = ref(false)

  function autoResizeComposer() {
    const el = composerEl.value
    if (!el) return
    // Expanded: pin the textarea to a large fixed height so "maximize" is
    // immediately visible even when there's little/no content to grow into.
    if (composerExpanded.value) {
      const expandedPx = Math.round(window.innerHeight * 0.6)
      el.style.height = `${expandedPx}px`
      el.style.overflowY = 'auto'
      return
    }
    // Collapsed: grow with content up to a cap, then scroll internally.
    const maxPx = 180
    el.style.height = 'auto'
    const next = Math.min(el.scrollHeight, maxPx)
    el.style.height = `${next}px`
    el.style.overflowY = el.scrollHeight > maxPx ? 'auto' : 'hidden'
  }

  function toggleComposerExpand() {
    composerExpanded.value = !composerExpanded.value
    nextTick(() => {
      autoResizeComposer()
      composerEl.value?.focus()
    })
  }

  // Reliably move focus into the composer. A single `nextTick` is not enough when
  // the composer is mounting for the first time (e.g. right after a new session is
  // created, `currentRunId` also drives a concurrent `router.replace`): the
  // textarea may not be in the DOM yet, or focus gets stolen as the route settles.
  // Retry across a few animation frames until it takes.
  function focusComposer(attempts = 8) {
    nextTick(() => {
      const el = composerEl.value
      if (el) {
        el.focus({ preventScroll: true })
        if (document.activeElement === el) return
      }
      if (attempts > 0) requestAnimationFrame(() => focusComposer(attempts - 1))
    })
  }

  // "Edit & resend" on a past user message: put its text (and images) back in
  // the composer to be edited and sent as a NEW message — the session is not
  // rewound. Offered only while the composer is on screen (not behind a docked
  // permission prompt). An unsent draft is only replaced after asking.

  async function editAndResend(text: string, images: ImageAttachment[]) {
    const hasDraft = !!followUpInput.value.trim() || pendingImages.value.length > 0 || pendingFiles.value.length > 0
    if (hasDraft && !(await confirm({
      title: t('run.replaceDraftTitle'),
      message: t('run.replaceDraftMessage'),
      confirmLabel: t('run.replaceDraftConfirm'),
      variant: 'primary',
    }))) return
    pendingImages.value = []
    pendingFiles.value = []
    followUpInput.value = text
    for (const img of images) pushPendingImage(img.media_type, img.data)
    focusComposer()
    // Caret at the end, after the value has rendered and the composer resized.
    nextTick(() => requestAnimationFrame(() => {
      const el = composerEl.value
      if (!el) return
      const end = el.value.length
      el.setSelectionRange(end, end)
      el.scrollTop = el.scrollHeight
    }))
  }

  // Resize on every value change: typing, paste, programmatic edits
  // (slash/mention insert), and clearing after a send.
  watch(followUpInput, () => autoResizeComposer(), { flush: 'post' })

  // ── @-mention file/folder autocomplete ───────────────────────────────────
  const mentionOpen = ref(false)
  const mentionQuery = ref('')
  const mentionStart = ref(0) // index of the `@` in followUpInput
  const mentionIndex = ref(0)
  const MENTION_LIMIT = 50

  // ── Slash-command palette (Claude advertises commands on system.init) ─────
  // Prefer the live session's list; when viewing a finished run from disk the
  // live session is gone, so fall back to the commands captured in the history.
  const slashCommands = computed(() => {
    const cmds = tMeta.value?.slashCommands
    if (cmds && cmds.length) return cmds
    // Brand-new session (no init event yet): fall back to the last commands this
    // engine advertised in any prior session.
    return live.cachedSlashCommands(effectiveEngine.value)
  })
  const slashOpen = ref(false)
  const slashQuery = ref('')
  const slashIndex = ref(0)
  const slashItems = computed(() => {
    const q = slashQuery.value.toLowerCase()
    return slashCommands.value.filter((c) => c.toLowerCase().startsWith(q)).slice(0, MENTION_LIMIT)
  })

  // Open the palette while the whole composer is a bare `/command` token.
  function detectSlash() {
    // Read straight from the DOM element rather than the v-model ref: while an IME
    // (e.g. Vietnamese Telex) is composing, Vue defers updating `followUpInput`
    // until `compositionend`, so the ref is stale on every `input` event. The
    // element's own `.value` is always current. Fall back to the ref pre-mount.
    const text = composerEl.value?.value ?? followUpInput.value
    const m = /^\/([a-zA-Z0-9_-]*)$/.exec(text)
    if (!m || !slashCommands.value.length) { slashOpen.value = false; return }
    slashQuery.value = m[1]
    slashIndex.value = 0
    slashOpen.value = true
  }

  function selectSlash(cmd: string) {
    followUpInput.value = `/${cmd}`
    slashOpen.value = false
    nextTick(() => {
      const el = composerEl.value
      if (el) { el.focus(); const pos = followUpInput.value.length; el.setSelectionRange(pos, pos) }
    })
  }

  function onComposerInput() {
    detectMention()
    detectSlash()
  }

  // Scoring scans the whole project list, so it runs on a debounced copy of the
  // query instead of every keystroke. Opening the picker / clearing the query
  // applies at once so the first list never lags.
  const MENTION_DEBOUNCE_MS = 80
  const mentionQueryDebounced = ref('')
  let mentionQueryTimer: ReturnType<typeof setTimeout> | null = null
  watch([mentionQuery, mentionOpen], ([q, open], [, wasOpen]) => {
    if (mentionQueryTimer) { clearTimeout(mentionQueryTimer); mentionQueryTimer = null }
    if (!q || (open && !wasOpen)) { mentionQueryDebounced.value = q; return }
    mentionQueryTimer = setTimeout(() => {
      mentionQueryTimer = null
      mentionQueryDebounced.value = mentionQuery.value
    }, MENTION_DEBOUNCE_MS)
  })
  onBeforeUnmount(() => { if (mentionQueryTimer) clearTimeout(mentionQueryTimer) })
  // Apply a pending query now, so a key that acts on the list (Enter/Tab/arrows)
  // never targets the list of a query the user already typed past.
  function flushMentionQuery() {
    if (!mentionQueryTimer) return
    clearTimeout(mentionQueryTimer)
    mentionQueryTimer = null
    mentionQueryDebounced.value = mentionQuery.value
  }

  const mentionItems = computed<ProjectEntry[]>(() => {
    const q = mentionQueryDebounced.value.toLowerCase()
    const src = projectFiles.value
    if (!q) return src.slice(0, MENTION_LIMIT)
    // Highest score first; ties keep the (alphabetical) source order.
    return topKByScore(src, (e) => scoreMention(e.path, q), MENTION_LIMIT)
  })

  // Detect an active `@token` immediately before the caret (no whitespace inside).
  function detectMention() {
    const el = composerEl.value
    if (!el) { mentionOpen.value = false; return }
    const caret = el.selectionStart ?? 0
    // Read from the DOM element, not the v-model ref: during IME composition Vue
    // keeps `followUpInput` stale until `compositionend`, which would make the
    // query empty and surface the first-50 (alphabetical) files instead.
    const text = el.value
    let i = caret - 1
    while (i >= 0) {
      const ch = text[i]
      if (ch === '@') break
      if (ch === ' ' || ch === '\n' || ch === '\t') { mentionOpen.value = false; return }
      i--
    }
    if (i < 0 || text[i] !== '@') { mentionOpen.value = false; return }
    // `@` must start a token (preceded by whitespace or be at the very start).
    const prev = i > 0 ? text[i - 1] : ''
    if (prev && !/\s/.test(prev)) { mentionOpen.value = false; return }
    const wasOpen = mentionOpen.value
    mentionStart.value = i
    mentionQuery.value = text.slice(i + 1, caret)
    mentionIndex.value = 0
    mentionOpen.value = true
    // Refresh the file list when a mention session first opens (not on every
    // keystroke) so files added to the folder since the last session appear.
    ensureProjectFiles(!wasOpen)
  }

  function selectMention(entry: ProjectEntry) {
    const el = composerEl.value
    const caret = el?.selectionStart ?? followUpInput.value.length
    const text = followUpInput.value
    const before = text.slice(0, mentionStart.value)
    const after = text.slice(caret)
    const insert = `@${entry.path}${entry.is_dir ? '/' : ''} `
    followUpInput.value = before + insert + after
    mentionOpen.value = false
    nextTick(() => {
      const pos = before.length + insert.length
      if (el) { el.focus(); el.setSelectionRange(pos, pos) }
    })
  }

  // Insert a file mention (`@path`) into the composer. Reached from the shared
  // file menu — the explorer's right-click AND a file window's ⋯ menu — which
  // broadcasts it, because the composer only exists here in the main window.
  // Inserts at the caret when the composer is focused, otherwise appends.
  function mentionFileInComposer(path: string) {
    const el = composerEl.value
    const cur = followUpInput.value
    const focused = el && document.activeElement === el
    const caret = focused ? (el!.selectionStart ?? cur.length) : cur.length
    const before = cur.slice(0, caret)
    const after = cur.slice(caret)
    const sep = before.length && !/\s$/.test(before) ? ' ' : ''
    const insert = `${sep}@${path} `
    followUpInput.value = before + insert + after
    mentionOpen.value = false
    nextTick(() => {
      const pos = (before + insert).length
      if (el) { el.focus(); el.setSelectionRange(pos, pos) }
    })
  }

  // ── Saved prompt library (edited in Settings → Prompt Templates) ──────────
  const savedPrompts = computed(() => parseSavedPrompts(appSettings.settings?.saved_prompts))

  // Insert a saved prompt at the caret, appending when the composer isn't
  // focused — same contract as `mentionFileInComposer`. Deliberately does NOT
  // send: the user reviews/edits first.
  function insertSavedPrompt(p: SavedPrompt) {
    const el = composerEl.value
    const cur = followUpInput.value
    const focused = el && document.activeElement === el
    const caret = focused ? (el!.selectionStart ?? cur.length) : cur.length
    const { value, caret: pos } = insertAtCaret(cur, caret, p.body)
    followUpInput.value = value
    nextTick(() => {
      if (el) { el.focus(); el.setSelectionRange(pos, pos) }
    })
  }

  // A reference from CapturePicker (Slack / web / note / todo) goes in like a saved prompt.
  function insertCaptureRef(text: string) {
    insertSavedPrompt({ id: '', title: '', body: text })
  }

  // A Slack thread / note / todo picked into this session's composer gets linked
  // to the session (best-effort: the reference is already inserted, a failure only
  // warns). Every session is a run from the moment it is created, so there is
  // always an id here.
  function linkPicked(target: LinkTarget) {
    const runId = currentRunId.value
    if (!runId) return
    linkTargetRun(target, runId, 'picker').catch((e) =>
      toast.error(t('sessionLink.pickerLinkFailed', { error: String(e) })),
    )
  }

  function onComposerKeydown(e: KeyboardEvent) {
    if (slashOpen.value && slashItems.value.length) {
      if (e.key === 'ArrowDown') {
        e.preventDefault()
        slashIndex.value = (slashIndex.value + 1) % slashItems.value.length
        return
      }
      if (e.key === 'ArrowUp') {
        e.preventDefault()
        slashIndex.value = (slashIndex.value - 1 + slashItems.value.length) % slashItems.value.length
        return
      }
      if (e.key === 'Enter' || e.key === 'Tab') {
        e.preventDefault()
        selectSlash(slashItems.value[slashIndex.value])
        return
      }
      if (e.key === 'Escape') {
        e.preventDefault()
        slashOpen.value = false
        return
      }
    }
    if (mentionOpen.value && ['ArrowDown', 'ArrowUp', 'Enter', 'Tab'].includes(e.key)) flushMentionQuery()
    if (mentionOpen.value && mentionItems.value.length) {
      if (mentionIndex.value >= mentionItems.value.length) mentionIndex.value = 0
      if (e.key === 'ArrowDown') {
        e.preventDefault()
        mentionIndex.value = (mentionIndex.value + 1) % mentionItems.value.length
        return
      }
      if (e.key === 'ArrowUp') {
        e.preventDefault()
        mentionIndex.value = (mentionIndex.value - 1 + mentionItems.value.length) % mentionItems.value.length
        return
      }
      if (e.key === 'Enter' || e.key === 'Tab') {
        e.preventDefault()
        selectMention(mentionItems.value[mentionIndex.value])
        return
      }
      if (e.key === 'Escape') {
        e.preventDefault()
        mentionOpen.value = false
        return
      }
    }
    // Enter (no Shift) sends; Shift+Enter inserts a newline.
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault()
      handleSendFollowUp()
    }
  }

  async function handleSendFollowUp() {
    mentionOpen.value = false
    const text = followUpInput.value.trim()
    const hasImages = pendingImages.value.length > 0
    const hasFiles = pendingFiles.value.length > 0
    if ((!text && !hasImages && !hasFiles) || !currentRunId.value || sendingFollowUp.value) return
    const id = currentRunId.value
    const isFetched = currentStatus.value === 'fetched'
    const wasRunning = currentStatus.value === 'running'
    const runEngine = effectiveEngine.value
    sendingFollowUp.value = true
    try {
      // Always confirm the budget BEFORE echoing anything into the timeline. On
      // decline nothing is pushed and no "thinking" indicator appears.
      const override = await preflightBudget(runEngine)
      if (override === null) return

      const images = takePendingImages()
      const prompt = composePrompt(text, takePendingFilePaths())

      if (isFetched) {
        // First message of a fetched run (fresh session or issue/PR): it becomes
        // the conductor goal.
        await launchConductor(id, prompt, images, override)
        followUpInput.value = ''
        return
      }

      // Show the user message right away, at the end of the conversation (read
      // the newest part first if the window sits mid-log). The run's own record
      // of it — streamed back once sent, or read from its log — replaces it.
      const tr = transcriptRef.value?.runId === id ? transcriptRef.value : null
      if (tr?.hasNewer.value) await tr.openLatest({ quiet: true, why: 'send:hasNewer' })
      tr?.echoUser(prompt, images)
      scrollOutputToBottom() // show the echo immediately
      follow.onSend() // keep following as the reply streams in

      const resumeWith = { permissionMode: permissionMode.value || undefined }
      // The resume borrows a prewarmed process, if any: it is not released.
      prewarm.sent(id)
      if (!wasRunning) {
        setLocalRunStatus(id, 'running')
        await live.activate(id, projectId.value)
        await runsStore.resumeRun(id, resumeWith.permissionMode, override)
      }

      // A turn that ends under this send doesn't lose it: the backend resumes the
      // run for it (with the same settings) once that turn is over.
      try {
        await runsStore.sendUserMessage(id, prompt, images, override, resumeWith)
      } catch (e) {
        // Not written yet (the session isn't reading its input), but queued and
        // delivered in order: the echo stays until its record comes in.
        if (!String(e).startsWith('INPUT_QUEUED')) throw e
      }
      followUpInput.value = ''
    } catch (e) {
      // Never sent: take the echo back (the draft stays in the composer); the
      // failure itself goes into the run's log.
      if (transcriptRef.value?.runId === id) transcriptRef.value.dropEcho()
      void reportLocalLine(id, t('run.sendFailed', { error: String(e) }))
    } finally {
      sendingFollowUp.value = false
    }
  }

  return {
    followUpInput,
    sendingFollowUp,
    pendingImages,
    pendingFiles,
    isDraggingFile,
    addDroppedPaths,
    removePendingFile,
    onPickFiles,
    onComposerPaste,
    removePendingImage,
    chatEligible,
    chatPlaceholder,
    chatSendLabel,
    composerVisible,
    primaryDisabled,
    handlePrimaryAction,
    sendSlashCommand,
    composerExpanded,
    autoResizeComposer,
    toggleComposerExpand,
    focusComposer,
    editAndResend,
    mentionOpen,
    mentionIndex,
    slashOpen,
    slashIndex,
    slashItems,
    selectSlash,
    onComposerInput,
    mentionItems,
    selectMention,
    mentionFileInComposer,
    savedPrompts,
    insertSavedPrompt,
    insertCaptureRef,
    linkPicked,
    onComposerKeydown,
  }
}
