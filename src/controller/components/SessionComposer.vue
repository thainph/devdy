<script setup lang="ts">
/**
 * Controller composer (Phase 4 parity, ported from RunView regions ~2603-2827 +
 * supporting logic). Backend-agnostic: props in, events out. Parity scope is
 * DELIBERATELY limited to four features — engine/model selectors, permission
 * mode, slash-command palette and `@`-mention/attachments; context-meter,
 * budget and engine handoff are OUT of scope.
 *
 * Tauri-free: attachments are read via the browser {@link FileReader} into
 * base64 (no Tauri fs); `@`-mention paths come from the `projectFiles` prop and
 * are inserted as backticked paths (mirroring the desktop's literal-path style).
 */
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  ArrowLeftRight, ArrowUp, BookMarked, ChevronDown, ChevronRight, Clock, Cpu, FileText, Maximize2, Minimize2, MoreHorizontal,
  Paperclip, Play, Search, Square, X,
} from 'lucide-vue-next'
import { Button } from '@/components/ui'
import ControllerConfirmDialog from './ControllerConfirmDialog.vue'
import type { OutboxEntry } from '../outbox'
import {
  composerButtonMode,
  composerHeights,
  createLongPressGuard,
  createTapConfirm,
  editNeedsConfirm,
} from '@/lib/controllerComposer'

const { t } = useI18n()
import {
  effectiveModelOptions,
} from '@/lib/engineOptions'
import type { FetchedModel } from '@/lib/engineOptions'
import { shortModelLabel } from '@/lib/modelShortLabel'
import type { CmdAttachment, SavedPromptInfo, SlashCommand } from '../protocol'
import { promptLabel } from '@/lib/savedPrompts'

/** One outbound turn assembled by the composer. */
export interface ComposerTurn {
  text: string
  mentions: string[]
  attachments: CmdAttachment[]
  /** Called by the transport owner only after the command was eligible and sent. */
  accept: () => void
}

const props = withDefaults(
  defineProps<{
    /** Slash commands to offer in the palette. */
    slashCommands?: SlashCommand[]
    /** The Host's saved prompt library (Settings → Prompt Templates). */
    savedPrompts?: SavedPromptInfo[]
    /** Project file paths for `@`-mention autocomplete. */
    projectFiles?: string[]
    permissionMode?: string
    /** Model pinned for this run; null = no pin (follow Settings). */
    modelPin?: string | null
    /** Whether the Host supports settings-driven runs (model-pin UI). */
    hasSettingsDriven?: boolean
    /** The engine the run is currently on (from runMeta), used for model picker and handoff direction. */
    effectiveEngine?: string
    /** Discovered models pushed by the Host (for the model-pin picker). */
    discoveredModels?: { codex: FetchedModel[] }
    /** True while the bound run is executing (drives Send vs Run + Cancel). */
    running?: boolean
    /** True while a turn is being sent (disables the primary button). */
    sending?: boolean
    /** True when the connection isn't ready — typing stays enabled, but Send queues. */
    disabled?: boolean
    /** Messages queued while offline (shown as "Waiting to send" above the input). */
    outboxEntries?: OutboxEntry[]
    /** Whether the Host supports cross-engine handoff (FEATURE_HANDOFF). */
    hasHandoff?: boolean
    /** The run this composer is bound to.  When null (new-session composer
     * before the Host has created the run) the model-pin picker is hidden:
     * there is nothing to pin to yet, and a silent no-op is confusing. */
    runId?: string | null
    /** Where the unsent text is kept on this device (per run), so a page
     * reload does not lose it; null keeps it in memory only. */
    draftKey?: string | null
    /** The visible (visual-viewport) height — the composer's height limits follow it. */
    viewportHeight?: number | null
    /** The soft keyboard is up: no safe-area padding under the field. */
    keyboardOpen?: boolean
    /** The run's current status ('fetched', 'running', 'done', etc.);
     * 'fetched' = no message sent yet, engine switch allowed. */
    runStatus?: string
    /** Whether the Host supports engine switching before the first message
     * (HOST_FEATURES `pre_start_engine`). Without this, engine segment is disabled. */
    hasPreStartEngine?: boolean
    /** The Settings default engine (`claude`/`codex`); null = older Host (no info). */
    settingsDefaultEngine?: string | null
    /** The Settings default model for the current engine; null = unknown/older Host. */
    settingsDefaultModel?: string | null
  }>(),
  {
    slashCommands: () => [],
    savedPrompts: () => [],
    projectFiles: () => [],
    permissionMode: '',
    modelPin: null,
    hasSettingsDriven: false,
    effectiveEngine: 'claude',
    discoveredModels: () => ({ codex: [] }),
    running: false,
    sending: false,
    disabled: false,
    draftKey: null,
    outboxEntries: () => [],
    hasHandoff: false,
    runId: null,
    viewportHeight: null,
    keyboardOpen: false,
    runStatus: undefined,
    hasPreStartEngine: false,
    settingsDefaultEngine: null,
    settingsDefaultModel: null,
  },
)

const emit = defineEmits<{
  send: [turn: ComposerTurn]
  cancel: []
  cancelOutbox: [id: string]
  'update:permissionMode': [value: string]
  'select-model-pin': [model: string | null]
  /** Ask the parent to (re)fetch the project file list (opened a mention). */
  requestFiles: []
  /** Ask the parent to (re)fetch the saved prompt library. */
  requestSavedPrompts: []
  /** User wants to switch engine for this run. */
  handoff: [targetEngine: string]
  /** The prompt field gained / lost focus (the session folds its strips meanwhile). */
  focusChange: [focused: boolean]
  'set-engine': [engine: string | null]
}>()

const MENTION_LIMIT = 50
const MAX_IMAGE_BYTES = 10 * 1024 * 1024

const text = ref('')
// Where the caret was when the textarea lost focus (tapping the saved prompt
// picker blurs it), so an inserted prompt lands there.
let lastCaret: number | null = null

// The unsent text survives a reload (the browser may reload a backgrounded or
// memory-starved page) and switching runs: one entry per run, dropped once
// sent or cleared.
const DRAFT_PREFIX = 'devdy.controller.draft:'
function readDraft(key: string | null): string {
  if (!key) return ''
  try {
    return localStorage.getItem(DRAFT_PREFIX + key) ?? ''
  } catch {
    return ''
  }
}
function writeDraft(key: string | null, value: string): void {
  if (!key) return
  try {
    if (value) localStorage.setItem(DRAFT_PREFIX + key, value)
    else localStorage.removeItem(DRAFT_PREFIX + key)
  } catch {
    // Storage unavailable: the draft lives in memory only.
  }
}
watch(
  () => props.draftKey,
  (key) => {
    text.value = readDraft(key)
    lastCaret = null
    nextTick(autoResize)
    // Prompts are edited on the desktop: refresh whenever a session opens.
    emit('requestSavedPrompts')
  },
  { immediate: true },
)
watch(text, (value) => writeDraft(props.draftKey, value))
const composerEl = ref<HTMLTextAreaElement | null>(null)
const fileInputEl = ref<HTMLInputElement | null>(null)

// A1: Detect touch devices (pointer: coarse) — evaluated once at setup. On touch
// devices Enter inserts a newline; only the Send button submits the form.
const isTouchDevice = typeof window !== 'undefined' && window.matchMedia?.('(pointer: coarse)').matches

// Inline error shown below the attachment strip instead of alert().
const attachError = ref('')
let attachErrorTimer: ReturnType<typeof setTimeout> | null = null
function showAttachError(msg: string): void {
  if (attachErrorTimer !== null) clearTimeout(attachErrorTimer)
  attachError.value = msg
  attachErrorTimer = setTimeout(() => { attachError.value = '' }, 5000)
}
onUnmounted(() => { if (attachErrorTimer !== null) clearTimeout(attachErrorTimer) })

// ── model pin options (settings-driven) ───────────────────────────────────
// When the host supports settings-driven runs, show a filtered model picker
// for the current engine instead of the full combined list.
const claudeModelOptions = computed(() =>
  effectiveModelOptions(props.effectiveEngine || 'claude', props.discoveredModels ?? { codex: [] }),
)

// ── run-settings popover ──────────────────────────────────────────────────
// One dropdown for engine / account / permission / model, mirroring the desktop
// run-settings menu. Three inline selects competed for width on a phone.
const settingsOpen = ref(false)
const settingsRoot = ref<HTMLElement | null>(null)

// ── saved prompt picker ───────────────────────────────────────────────────
// Desktop parity (SavedPromptPicker): search title + body, ↑ ↓ move, Enter
// inserts. The prompt goes in at the caret on its own line and is never sent,
// so the user can review it first.
const promptsOpen = ref(false)
const promptsRoot = ref<HTMLElement | null>(null)
const promptQuery = ref('')
const promptIndex = ref(0)
const promptSearchEl = ref<HTMLInputElement | null>(null)

const promptItems = computed(() => {
  const q = promptQuery.value.trim().toLowerCase()
  if (!q) return props.savedPrompts
  return props.savedPrompts.filter((p) => `${p.title}\n${p.body}`.toLowerCase().includes(q))
})

/** One-line body preview; an untitled prompt's label already is its first line. */
function promptPreview(p: SavedPromptInfo): string {
  const lines = p.body.split('\n').map((l) => l.trim()).filter(Boolean)
  return (p.title.trim() ? lines[0] : lines[1]) ?? ''
}

function togglePrompts(): void {
  promptsOpen.value = !promptsOpen.value
  if (!promptsOpen.value) return
  settingsOpen.value = false
  promptQuery.value = ''
  promptIndex.value = 0
  emit('requestSavedPrompts')
  // Only autofocus with a real pointer: on a phone it would pop the keyboard
  // over the list.
  if (window.matchMedia?.('(pointer: fine)').matches) {
    nextTick(() => promptSearchEl.value?.focus())
  }
}

function insertPrompt(p: SavedPromptInfo): void {
  promptsOpen.value = false
  const cur = text.value
  const caret = Math.min(lastCaret ?? cur.length, cur.length)
  const before = cur.slice(0, caret)
  const after = cur.slice(caret)
  // Keep an existing draft readable by dropping the prompt onto its own line.
  const sep = before.length && !/\n$/.test(before) ? '\n' : ''
  const insert = `${sep}${p.body}`
  text.value = before + insert + after
  const pos = (before + insert).length
  lastCaret = pos
  nextTick(() => {
    const el = composerEl.value
    if (el) {
      el.focus()
      el.setSelectionRange(pos, pos)
    }
  })
}

function onPromptSearchKeydown(e: KeyboardEvent): void {
  if (e.isComposing || e.keyCode === 229) return
  const n = promptItems.value.length
  if (e.key === 'ArrowDown' && n) {
    e.preventDefault()
    promptIndex.value = (promptIndex.value + 1) % n
  } else if (e.key === 'ArrowUp' && n) {
    e.preventDefault()
    promptIndex.value = (promptIndex.value - 1 + n) % n
  } else if (e.key === 'Enter' && n) {
    e.preventDefault()
    insertPrompt(promptItems.value[promptIndex.value])
  } else if (e.key === 'Escape') {
    e.preventDefault()
    promptsOpen.value = false
  }
}
watch(promptQuery, () => {
  promptIndex.value = 0
})

// One outside-tap handler for the three popovers (menu, saved prompts, run
// settings): a tap on the action button or inside the open popover keeps it.
function onDocPointerDown(e: PointerEvent): void {
  const target = e.target as HTMLElement | null
  if (!target) return
  if (actionRoot.value?.contains(target)) return
  // The select's dropdown teleports outside our root, so clicking an option
  // would otherwise close the whole menu before the choice registers.
  if (target.closest('[data-app-select-dropdown]')) return
  if (menuOpen.value && !menuRoot.value?.contains(target)) closeMenu()
  if (promptsOpen.value && !promptsRoot.value?.contains(target)) promptsOpen.value = false
  if (settingsOpen.value && !settingsRoot.value?.contains(target)) settingsOpen.value = false
}
onMounted(() => document.addEventListener('pointerdown', onDocPointerDown))
onUnmounted(() => document.removeEventListener('pointerdown', onDocPointerDown))

const focused = ref(false)
function onComposerFocus(): void {
  focused.value = true
  emit('focusChange', true)
}
function onComposerBlur(): void {
  mentionOpen.value = false
  slashOpen.value = false
  lastCaret = composerEl.value?.selectionStart ?? null
  focused.value = false
  emit('focusChange', false)
}
onUnmounted(() => {
  if (focused.value) emit('focusChange', false)
})

const engineName = computed(() => (props.effectiveEngine === 'codex' ? 'Codex' : 'Claude'))

const effectiveModelLabel = computed(() => {
  const model = props.modelPin || props.settingsDefaultModel || ''
  return model ? shortModelLabel(model) : ''
})

/** True when this session's settings differ from Settings defaults. */
const isCustom = computed(() => {
  if (!!props.modelPin || !!props.permissionMode) return true
  // When the Host reports a default engine and the run uses a different one, that's a customization.
  if (props.settingsDefaultEngine && props.effectiveEngine !== props.settingsDefaultEngine) return true
  return false
})

/** Can the user switch engines? Only for fetched (pre-start) runs with host support. */
const canSwitchEngine = computed(() => !!props.hasPreStartEngine && props.runStatus === 'fetched')

/** Model options for chips (excludes the Default '' entry — that's a separate chip). */
const modelChipOptions = computed(() =>
  claudeModelOptions.value.filter((o) => o.value !== ''),
)

/** Short permission labels for chips (computed so t() is in scope). */
const permChips = computed(() => [
  { value: '', label: t('controller.composer.permChips.default') },
  { value: 'default', label: t('controller.composer.permChips.ask') },
  { value: 'acceptEdits', label: t('controller.composer.permChips.editFiles') },
  { value: 'plan', label: t('controller.composer.permChips.planOnly') },
  { value: 'auto', label: t('controller.composer.permChips.auto') },
  { value: 'bypassPermissions', label: t('controller.composer.permChips.bypass') },
])

const badgeLabel = computed(() => {
  if (effectiveModelLabel.value) return `${engineName.value} · ${effectiveModelLabel.value}`
  return engineName.value
})

/** Label used in the ⋯ menu's "Run settings" row. */
const settingsBadge = computed(() => {
  return isCustom.value ? `${badgeLabel.value} ●` : badgeLabel.value
})

// ── attachments (base64 images) + file references ─────────────────────────
interface PendingImage {
  id: string
  mime: string
  data: string // base64 (no data-URL prefix)
  url: string // data URL for the thumbnail
}
interface PendingFile {
  id: string
  name: string
  path: string
}
const pendingImages = ref<PendingImage[]>([])
const pendingFiles = ref<PendingFile[]>([])
let imageSeq = 0
let fileSeq = 0

function pushPendingImage(mime: string, data: string): void {
  pendingImages.value.push({ id: `img-${imageSeq++}`, mime, data, url: `data:${mime};base64,${data}` })
}

function addImageFile(file: File | null): void {
  if (!file || !file.type.startsWith('image/')) return
  if (file.size > MAX_IMAGE_BYTES) {
    showAttachError(t('controller.composer.imageTooLarge', { size: MAX_IMAGE_BYTES / 1024 / 1024 }))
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

function removePendingImage(id: string): void {
  pendingImages.value = pendingImages.value.filter((img) => img.id !== id)
}

// One picker for everything: images go to the thumbnail strip, other files are
// attached by name (embedded base64). The FileReader reads them the same way;
// the Host receives {name, mime, data_base64}.
const pendingFileData = new Map<string, CmdAttachment>()

function onPickFiles(e: Event): void {
  const inp = e.target as HTMLInputElement
  for (const f of Array.from(inp.files ?? [])) addAttachedFile(f)
  inp.value = ''
}

function addAttachedFile(file: File): void {
  if (file.type.startsWith('image/')) {
    addImageFile(file)
    return
  }
  if (file.size > MAX_IMAGE_BYTES) {
    showAttachError(t('controller.composer.fileTooLarge', { size: MAX_IMAGE_BYTES / 1024 / 1024 }))
    return
  }
  const id = `file-${fileSeq++}`
  const reader = new FileReader()
  reader.onload = () => {
    const url = String(reader.result || '')
    const comma = url.indexOf(',')
    if (comma < 0) return
    pendingFileData.set(id, {
      name: file.name,
      mime: file.type || 'application/octet-stream',
      data_base64: url.slice(comma + 1),
    })
    pendingFiles.value.push({ id, name: file.name, path: file.name })
  }
  reader.readAsDataURL(file)
}

function removePendingFile(id: string): void {
  pendingFiles.value = pendingFiles.value.filter((f) => f.id !== id)
  pendingFileData.delete(id)
}

function onComposerPaste(e: ClipboardEvent): void {
  const items = e.clipboardData?.items
  if (!items) return
  let handled = false
  for (const item of items) {
    if (item.kind === 'file' && item.type.startsWith('image/')) {
      const file = item.getAsFile()
      if (file) {
        addImageFile(file)
        handled = true
      }
    }
  }
  if (handled) e.preventDefault()
}

// ── auto-resize / expand ───────────────────────────────────────────────────
const composerExpanded = ref(false)

// Both limits follow the VISIBLE height (above the soft keyboard), not
// innerHeight, which on iOS keeps the full layout height behind the keyboard.
function autoResize(): void {
  const el = composerEl.value
  if (!el) return
  const heights = composerHeights(props.viewportHeight, window.innerHeight)
  if (composerExpanded.value) {
    el.style.height = `${heights.expanded}px`
    el.style.overflowY = 'auto'
    return
  }
  // Empty: one row — a long placeholder must not grow the field.
  if (!text.value) {
    el.style.height = ''
    el.style.overflowY = 'hidden'
    return
  }
  const maxPx = heights.max
  el.style.height = 'auto'
  const next = Math.min(el.scrollHeight, maxPx)
  el.style.height = `${next}px`
  el.style.overflowY = el.scrollHeight > maxPx ? 'auto' : 'hidden'
}

function toggleExpand(): void {
  composerExpanded.value = !composerExpanded.value
  nextTick(() => {
    autoResize()
    composerEl.value?.focus()
  })
}

watch(text, () => autoResize(), { flush: 'post' })
watch(() => props.viewportHeight, () => autoResize(), { flush: 'post' })

// ── slash-command palette ──────────────────────────────────────────────────
const slashOpen = ref(false)
const slashQuery = ref('')
const slashIndex = ref(0)
const slashItems = computed(() => {
  const q = slashQuery.value.toLowerCase()
  return props.slashCommands
    .map((c) => c.name)
    .filter((name) => name.toLowerCase().startsWith(q))
    .slice(0, MENTION_LIMIT)
})

function detectSlash(): void {
  const t = composerEl.value?.value ?? text.value
  const m = /^\/([a-zA-Z0-9_-]*)$/.exec(t)
  if (!m || !props.slashCommands.length) {
    slashOpen.value = false
    return
  }
  slashQuery.value = m[1]
  slashIndex.value = 0
  slashOpen.value = true
}

function selectSlash(name: string): void {
  text.value = `/${name}`
  slashOpen.value = false
  nextTick(() => {
    const el = composerEl.value
    if (el) {
      el.focus()
      const pos = text.value.length
      el.setSelectionRange(pos, pos)
    }
  })
}

// ── @-mention autocomplete ─────────────────────────────────────────────────
const mentionOpen = ref(false)
const mentionQuery = ref('')
const mentionStart = ref(0)
const mentionIndex = ref(0)

function scoreMention(path: string, q: string): number {
  const lp = path.toLowerCase()
  const slash = lp.lastIndexOf('/')
  const base = slash >= 0 ? lp.slice(slash + 1) : lp
  if (base === q) return 1000
  if (base.startsWith(q)) return 900 - base.length
  const bi = base.indexOf(q)
  if (bi >= 0) return 700 - bi - base.length * 0.01
  const pi = lp.indexOf(q)
  if (pi >= 0) return 500 - pi - lp.length * 0.01
  let qi = 0
  for (let i = 0; i < lp.length && qi < q.length; i++) {
    if (lp[i] === q[qi]) qi++
  }
  if (qi === q.length) return 200 - lp.length * 0.01
  return -1
}

const mentionItems = computed<string[]>(() => {
  const q = mentionQuery.value.toLowerCase()
  const src = props.projectFiles
  if (!q) return src.slice(0, MENTION_LIMIT)
  const scored: Array<{ p: string; s: number }> = []
  for (const p of src) {
    const s = scoreMention(p, q)
    if (s >= 0) scored.push({ p, s })
  }
  scored.sort((a, b) => b.s - a.s)
  return scored.slice(0, MENTION_LIMIT).map((x) => x.p)
})

function detectMention(): void {
  const el = composerEl.value
  if (!el) {
    mentionOpen.value = false
    return
  }
  const caret = el.selectionStart ?? 0
  const t = el.value
  let i = caret - 1
  while (i >= 0) {
    const ch = t[i]
    if (ch === '@') break
    if (ch === ' ' || ch === '\n' || ch === '\t') {
      mentionOpen.value = false
      return
    }
    i--
  }
  if (i < 0 || t[i] !== '@') {
    mentionOpen.value = false
    return
  }
  const prev = i > 0 ? t[i - 1] : ''
  if (prev && !/\s/.test(prev)) {
    mentionOpen.value = false
    return
  }
  const wasOpen = mentionOpen.value
  mentionStart.value = i
  mentionQuery.value = t.slice(i + 1, caret)
  mentionIndex.value = 0
  mentionOpen.value = true
  // Ask the parent to (re)fetch files when a mention session first opens.
  if (!wasOpen) emit('requestFiles')
}

function selectMention(path: string): void {
  const el = composerEl.value
  const caret = el?.selectionStart ?? text.value.length
  const before = text.value.slice(0, mentionStart.value)
  const after = text.value.slice(caret)
  const insert = `\`${path}\` `
  text.value = before + insert + after
  mentionOpen.value = false
  nextTick(() => {
    const pos = before.length + insert.length
    if (el) {
      el.focus()
      el.setSelectionRange(pos, pos)
    }
  })
}

function onInput(): void {
  detectMention()
  detectSlash()
}

// ── primary action / labels ────────────────────────────────────────────────
const hasContent = computed(
  () => text.value.trim().length > 0 || pendingImages.value.length > 0 || pendingFiles.value.length > 0,
)

const buttonMode = computed(() => composerButtonMode({ hasContent: hasContent.value }))

const sendKind = computed<'sending' | 'send' | 'run'>(() => {
  if (props.sending) return 'sending'
  if (props.running) return 'send'
  return 'run'
})

const sendLabel = computed(() => {
  switch (sendKind.value) {
    case 'sending':
      return t('controller.composer.sending')
    case 'send':
      return t('controller.composer.send')
    default:
      return t('controller.composer.run')
  }
})

const primaryDisabled = computed(() => {
  // B6: `disabled` (disconnected) no longer blocks the button — the message
  // goes to the outbox and is sent on reconnect. Only `sending` (ack in flight)
  // disables the button, since a double-send is worse than a brief block.
  if (props.sending) return true
  // A "Run" with no content still triggers the default prompt on the host.
  if (!props.running) return false
  return !hasContent.value
})

const placeholder = computed(() => {
  if (props.running) {
    return isTouchDevice
      ? t('controller.composer.placeholderRunningTouch')
      : t('controller.composer.placeholderRunning')
  }
  return isTouchDevice
    ? t('controller.composer.placeholderIdleTouch')
    : t('controller.composer.placeholderIdle')
})

function collectMentions(): string[] {
  // Extract backticked paths that match a known project file.
  const known = new Set(props.projectFiles)
  const out: string[] = []
  const re = /`([^`]+)`/g
  let m: RegExpExecArray | null
  while ((m = re.exec(text.value))) {
    const p = m[1].trim().replace(/\/$/, '')
    if (known.has(p) && !out.includes(p)) out.push(p)
  }
  return out
}

function submit(): void {
  if (primaryDisabled.value) return
  const attachments: CmdAttachment[] = [
    ...pendingImages.value.map((img) => ({ name: `${img.id}`, mime: img.mime, data_base64: img.data })),
    ...pendingFiles.value.map((f) => pendingFileData.get(f.id)).filter((a): a is CmdAttachment => !!a),
  ]
  // Drop the stored draft under the key it was typed in: a new session's first
  // turn swaps the key (draft:<project> → run id) in the same tick, so the text
  // watcher would clear the new key and leave the old draft behind.
  const key = props.draftKey
  let accepted = false
  const accept = (): void => {
    if (accepted) return
    accepted = true
    writeDraft(key, '')
    // Already on another run: its text is that run's own draft.
    if (props.draftKey === key) text.value = ''
    pendingImages.value = []
    pendingFiles.value = []
    pendingFileData.clear()
    mentionOpen.value = false
    slashOpen.value = false
    nextTick(autoResize)
  }
  // Keep the draft and attachments until the connection confirms this command
  // was eligible for the authenticated ACTIVE channel and WebSocket.send did
  // not fail synchronously.
  emit('send', { text: text.value.trim(), mentions: collectMentions(), attachments, accept })
}

function onKeydown(e: KeyboardEvent): void {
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
  if (mentionOpen.value && mentionItems.value.length) {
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
  // A1: On touch devices Enter inserts a newline; only the Send button submits.
  // On desktop/hardware-keyboard devices Enter sends (Shift+Enter = newline).
  if (e.key === 'Enter' && !e.shiftKey && !isTouchDevice) {
    e.preventDefault()
    submit()
  }
}

// ── the one action button: Send with content, "⋯" (menu) without ──────────
const menuOpen = ref(false)
const menuRoot = ref<HTMLElement | null>(null)
const actionRoot = ref<HTMLElement | null>(null)
const stopArmed = ref(false)
const stopConfirm = createTapConfirm({
  onConfirm: () => {
    closeMenu()
    emit('cancel')
  },
  onChange: (armed) => { stopArmed.value = armed },
})
onUnmounted(() => stopConfirm.reset())
watch(() => props.running, (running) => { if (!running) stopConfirm.reset() })

function openMenu(): void {
  promptsOpen.value = false
  settingsOpen.value = false
  menuOpen.value = true
}
function closeMenu(): void {
  menuOpen.value = false
  stopConfirm.reset()
}

const LONG_PRESS_MS = 450
let pressTimer: ReturnType<typeof setTimeout> | null = null
const longPress = createLongPressGuard()
function clearPress(): void {
  if (pressTimer) clearTimeout(pressTimer)
  pressTimer = null
}
function onActionPressStart(): void {
  longPress.reset()
  clearPress()
  if (buttonMode.value !== 'send') return
  pressTimer = setTimeout(() => {
    longPress.fired()
    markHoldHintSeen()
    openMenu()
  }, LONG_PRESS_MS)
}
/** The Send button's pointer went up or left it. */
function onActionRelease(): void {
  clearPress()
  longPress.released(Date.now())
}
/** The press was cancelled (scroll, system gesture): no click follows. */
function onActionCancel(): void {
  clearPress()
  longPress.reset()
}
function onActionClick(): void {
  clearPress()
  // The long-press already opened the menu; its release is not a tap.
  if (longPress.takeClick(Date.now())) return
  if (buttonMode.value === 'send') {
    closeMenu()
    submit()
  } else if (menuOpen.value) {
    closeMenu()
  } else {
    openMenu()
  }
}
onUnmounted(clearPress)

function menuAction(fn: () => void): void {
  closeMenu()
  fn()
}
function menuSubmit(): void {
  closeMenu()
  submit()
}

// One-time hint that the Send button also holds the menu.
const HOLD_HINT_KEY = 'devdy.controller.composerHoldHintSeen'
const holdHint = ref(false)
let holdHintTimer: ReturnType<typeof setTimeout> | null = null
function holdHintSeen(): boolean {
  try {
    return localStorage.getItem(HOLD_HINT_KEY) === '1'
  } catch {
    return true
  }
}
function markHoldHintSeen(): void {
  holdHint.value = false
  if (holdHintTimer) clearTimeout(holdHintTimer)
  holdHintTimer = null
  try {
    localStorage.setItem(HOLD_HINT_KEY, '1')
  } catch {
    // Storage unavailable: the hint may show again next visit.
  }
}
watch(buttonMode, (mode) => {
  if (mode !== 'send' || !isTouchDevice || holdHint.value || holdHintSeen()) return
  holdHint.value = true
  holdHintTimer = setTimeout(markHoldHintSeen, 4000)
})
onUnmounted(() => { if (holdHintTimer) clearTimeout(holdHintTimer) })

function resetToDefaults(): void {
  if (props.modelPin) emit('select-model-pin', null)
  if (props.permissionMode !== '') emit('update:permissionMode', '')
  // Reset engine only when the run hasn't started and it actually differs from the Settings default.
  if (canSwitchEngine.value && props.settingsDefaultEngine && props.effectiveEngine !== props.settingsDefaultEngine) {
    emit('set-engine', null)
  }
}

const handoffTarget = computed(() => (props.effectiveEngine === 'codex' ? 'claude' : 'codex'))
const handoffLabel = computed(() =>
  props.effectiveEngine === 'codex' ? t('controller.handoff.continueInClaude') : t('controller.handoff.continueInCodex'),
)

/** No safe-area gap above the soft keyboard (the home indicator is under it). */
const keyboardUp = computed(() => props.keyboardOpen || (focused.value && isTouchDevice))

// ── edit & resend: never silently overwrite a draft ────────────────────────
const pendingReplace = ref<string | null>(null)

function applyText(val: string): void {
  text.value = val
  nextTick(() => {
    autoResize()
    composerEl.value?.focus()
  })
}

function insertText(val: string) {
  if (editNeedsConfirm(text.value, val)) {
    pendingReplace.value = val
    return
  }
  applyText(val)
}

function confirmReplace(): void {
  const val = pendingReplace.value
  pendingReplace.value = null
  if (val !== null) applyText(val)
}

defineExpose({ insertText })
</script>

<template>
  <!-- A1: Safe-area inset keeps the composer above the iOS home indicator —
       dropped while the soft keyboard is up (the indicator sits under it). -->
  <div
    class="ctl-glass-fill border-t border-border bg-card/40 px-2 pt-1.5 shrink-0"
    :style="{ paddingBottom: keyboardUp ? '0.375rem' : 'calc(0.375rem + env(safe-area-inset-bottom, 0px))' }"
  >
    <div class="relative">
      <!-- Slash-command palette -->
      <div
        v-if="slashOpen && slashItems.length"
        class="absolute bottom-full left-0 mb-1 max-h-60 w-72 max-w-[80vw] overflow-y-auto rounded-md border border-border bg-popover shadow-lg z-20"
      >
        <ul class="py-1 text-xs">
          <li
            v-for="(cmd, i) in slashItems"
            :key="cmd"
            class="flex items-center gap-2 px-3 py-1.5 cursor-pointer font-mono"
            :class="i === slashIndex ? 'bg-primary/15 text-foreground' : 'text-foreground/80 hover:bg-muted'"
            @mousedown.prevent="selectSlash(cmd)"
            @mouseenter="slashIndex = i"
          >
            <span class="text-primary">/</span>
            <span class="truncate">{{ cmd }}</span>
          </li>
        </ul>
      </div>

      <!-- @-mention autocomplete -->
      <div
        v-if="mentionOpen && mentionItems.length"
        class="absolute bottom-full left-0 mb-1 max-h-60 w-[28rem] max-w-[80vw] overflow-y-auto rounded-md border border-border bg-popover shadow-lg z-20"
      >
        <ul class="py-1 text-xs">
          <li
            v-for="(item, i) in mentionItems"
            :key="item"
            class="flex items-center gap-2 px-3 py-1.5 cursor-pointer font-mono"
            :class="i === mentionIndex ? 'bg-primary/15 text-foreground' : 'text-foreground/80 hover:bg-muted'"
            @mousedown.prevent="selectMention(item)"
            @mouseenter="mentionIndex = i"
          >
            <FileText class="h-3.5 w-3.5 shrink-0 opacity-60" :stroke-width="2" />
            <span class="truncate">{{ item }}</span>
          </li>
        </ul>
      </div>

      <!-- B6: Offline outbox entries — messages queued while disconnected. -->
      <div v-if="outboxEntries && outboxEntries.length" class="mb-2 space-y-1">
        <div
          v-for="entry in outboxEntries"
          :key="entry.id"
          class="flex items-start gap-2 rounded-md border border-warning/40 bg-warning/10 px-2.5 py-1.5 text-xs"
        >
          <Clock class="mt-0.5 h-3.5 w-3.5 shrink-0 text-warning" :stroke-width="2" />
          <span class="flex-1 truncate font-mono text-foreground/80">{{ entry.text || t('controller.composer.outboxNoText') }}</span>
          <span v-if="entry.status === 'orphaned'" class="shrink-0 text-destructive">{{ t('controller.composer.outboxNotSent') }}</span>
          <span v-else-if="entry.status === 'sending'" class="shrink-0 text-subtle-foreground">{{ t('controller.composer.outboxSending') }}</span>
          <button
            v-if="entry.status !== 'sending'"
            type="button"
            class="relative shrink-0 text-subtle-foreground hover:text-foreground cursor-pointer before:absolute before:-inset-2.5"
            :title="t('controller.composer.cancelOutbox')"
            :aria-label="t('controller.composer.cancelOutbox')"
            @click="emit('cancelOutbox', entry.id)"
          >
            <X class="h-3 w-3" :stroke-width="2.5" />
          </button>
        </div>
      </div>

      <!-- Image thumbnails -->
      <div v-if="pendingImages.length" class="flex flex-wrap gap-2 mb-2">
        <div
          v-for="img in pendingImages"
          :key="img.id"
          class="relative h-16 w-16 rounded-md border border-border"
        >
          <img :src="img.url" class="h-full w-full rounded-md object-cover" :alt="t('run.attachedImage')" />
          <!-- Always shown (phones have no hover); the ::before pads the hit area to 44px. -->
          <button
            type="button"
            class="ctl-glass-fill-bg absolute top-0.5 right-0.5 h-6 w-6 rounded-full bg-background/80 border border-border flex items-center justify-center text-foreground/70 hover:text-foreground hover:bg-background cursor-pointer before:absolute before:-inset-2.5"
            :title="t('controller.composer.removeImage')"
            :aria-label="t('controller.composer.removeImage')"
            @click="removePendingImage(img.id)"
          >
            <X class="h-3 w-3" :stroke-width="2.5" />
          </button>
        </div>
      </div>

      <!-- File chips -->
      <div v-if="pendingFiles.length" class="flex flex-wrap gap-1.5 mb-2">
        <div
          v-for="file in pendingFiles"
          :key="file.id"
          class="group flex items-center gap-1.5 h-7 pl-2 pr-1 rounded-md border border-border bg-muted/40 text-xs max-w-64"
          :title="file.name"
        >
          <FileText class="h-3.5 w-3.5 shrink-0 opacity-60" :stroke-width="2" />
          <span class="truncate font-mono">{{ file.name }}</span>
          <button
            type="button"
            class="relative h-6 w-6 rounded-full flex items-center justify-center text-subtle-foreground hover:text-foreground hover:bg-background cursor-pointer shrink-0 before:absolute before:-inset-2.5"
            :title="t('controller.composer.removeFile')"
            :aria-label="t('controller.composer.removeFile')"
            @click="removePendingFile(file.id)"
          >
            <X class="h-2.5 w-2.5" :stroke-width="2.5" />
          </button>
        </div>
      </div>

      <!-- A1: accept makes camera-roll + camera available on iOS while still
           allowing other file types (the Files picker is always reachable). -->
      <input
        ref="fileInputEl"
        type="file"
        multiple
        class="hidden"
        accept="image/*,.pdf,.txt,.md,.json,.csv,.xml,.ts,.mjs,.js,.py,.rs,.go,.java,.c,.cpp,.h,.toml,.yaml,.yml"
        @change="onPickFiles"
      />

      <!-- Inline attachment error (replaces alert()) -->
      <p v-if="attachError" class="mb-1.5 px-1 text-xs text-destructive">{{ attachError }}</p>

      <!-- Composer menu ("⋯", or a long-press on Send). -->
      <div
        v-if="menuOpen"
        ref="menuRoot"
        role="menu"
        class="absolute bottom-full right-0 z-30 mb-2 w-80 max-w-full rounded-xl border border-border bg-popover p-1.5 shadow-lg shadow-black/20"
        :aria-label="t('controllerSession.menu.title')"
        @pointerdown.prevent
      >
        <div class="grid grid-flow-col auto-cols-fr gap-1">
          <button
            type="button"
            role="menuitem"
            class="flex min-h-14 flex-col items-center justify-center gap-1 rounded-lg px-1 text-2xs text-popover-foreground hover:bg-accent active:bg-accent cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed"
            :disabled="sending"
            @click="menuAction(() => fileInputEl?.click())"
          >
            <Paperclip class="h-5 w-5 text-muted-foreground" :stroke-width="1.75" />
            <span class="truncate max-w-full">{{ t('controllerSession.menu.attach') }}</span>
          </button>
          <button
            v-if="savedPrompts.length"
            type="button"
            role="menuitem"
            class="flex min-h-14 flex-col items-center justify-center gap-1 rounded-lg px-1 text-2xs text-popover-foreground hover:bg-accent active:bg-accent cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed"
            :disabled="sending"
            @click="menuAction(togglePrompts)"
          >
            <BookMarked class="h-5 w-5 text-muted-foreground" :stroke-width="1.75" />
            <span class="truncate max-w-full">{{ t('controllerSession.menu.savedPrompts') }}</span>
          </button>
          <button
            type="button"
            role="menuitem"
            class="flex min-h-14 flex-col items-center justify-center gap-1 rounded-lg px-1 text-2xs text-popover-foreground hover:bg-accent active:bg-accent cursor-pointer"
            @click="menuAction(toggleExpand)"
          >
            <component :is="composerExpanded ? Minimize2 : Maximize2" class="h-5 w-5 text-muted-foreground" :stroke-width="1.75" />
            <span class="truncate max-w-full">{{ composerExpanded ? t('controllerSession.menu.collapse') : t('controllerSession.menu.expand') }}</span>
          </button>
          <button
            v-if="hasHandoff"
            type="button"
            role="menuitem"
            class="flex min-h-14 flex-col items-center justify-center gap-1 rounded-lg px-1 text-2xs text-popover-foreground hover:bg-accent active:bg-accent cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed"
            :disabled="running"
            :title="running ? t('controller.handoff.disabledRunning') : handoffLabel"
            @click="menuAction(() => emit('handoff', handoffTarget))"
          >
            <ArrowLeftRight class="h-5 w-5 text-muted-foreground" :stroke-width="1.75" />
            <span class="truncate max-w-full">{{ t('controllerSession.menu.handoff') }}</span>
          </button>
        </div>

        <div class="mt-1 border-t border-border/60 pt-1 space-y-0.5">
          <button
            type="button"
            role="menuitem"
            class="flex min-h-11 w-full items-center gap-2.5 rounded-lg px-2.5 text-left text-sm text-popover-foreground hover:bg-accent active:bg-accent cursor-pointer"
            @click="menuAction(() => { settingsOpen = true })"
          >
            <Cpu class="h-4 w-4 shrink-0 text-muted-foreground" :stroke-width="1.75" />
            <span class="shrink-0">{{ t('controller.composer.runSettings') }}</span>
            <span class="min-w-0 flex-1 truncate text-right text-meta text-muted-foreground">{{ settingsBadge }}</span>
            <ChevronRight class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="2" />
          </button>
          <button
            v-if="running"
            type="button"
            role="menuitem"
            class="flex min-h-11 w-full items-center gap-2.5 rounded-lg px-2.5 text-left text-sm cursor-pointer transition-colors"
            :class="stopArmed ? 'bg-destructive text-destructive-foreground' : 'text-destructive hover:bg-destructive/10 active:bg-destructive/10'"
            @click="stopConfirm.tap()"
          >
            <Square class="h-3.5 w-3.5 shrink-0" :stroke-width="2" fill="currentColor" />
            <span class="flex-1 truncate">{{ stopArmed ? t('controllerSession.menu.stopConfirm') : t('controllerSession.menu.stop') }}</span>
          </button>
          <button
            v-if="hasContent || !running"
            type="button"
            role="menuitem"
            class="flex min-h-11 w-full items-center gap-2.5 rounded-lg px-2.5 text-left text-sm font-medium text-primary hover:bg-primary/10 active:bg-primary/10 cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed"
            :disabled="primaryDisabled"
            @click="menuSubmit"
          >
            <component :is="sendKind === 'run' && !hasContent ? Play : ArrowUp" class="h-4 w-4 shrink-0" :stroke-width="2" />
            <span class="flex-1 truncate">{{ sendKind === 'run' && !hasContent ? t('controller.composer.run') : t('controller.composer.send') }}</span>
          </button>
        </div>
      </div>

      <!-- Saved prompt picker (from the menu). -->
      <div
        v-if="promptsOpen"
        ref="promptsRoot"
        role="dialog"
        class="absolute bottom-full right-0 z-30 mb-2 w-80 max-w-full rounded-md border border-border bg-popover p-1.5 shadow-lg shadow-black/20"
        :aria-label="t('controller.composer.savedPrompts')"
      >
        <div class="relative mb-1">
          <Search
            class="pointer-events-none absolute left-2 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground"
            :stroke-width="1.75"
          />
          <input
            ref="promptSearchEl"
            v-model="promptQuery"
            type="text"
            class="h-8 w-full rounded border border-border bg-background pl-7 pr-2 text-xs text-foreground outline-none focus:ring-1 focus:ring-ring"
            :placeholder="t('controller.composer.savedPromptsSearch')"
            @keydown="onPromptSearchKeydown"
          >
        </div>
        <div class="max-h-72 overflow-y-auto">
          <p
            v-if="promptItems.length === 0"
            class="px-2.5 py-4 text-center text-meta text-muted-foreground"
          >
            {{ t('controller.composer.savedPromptsEmpty') }}
          </p>
          <button
            v-for="(p, i) in promptItems"
            v-else
            :key="p.id"
            type="button"
            class="flex w-full cursor-pointer items-start gap-2 rounded px-2.5 py-1.5 text-left transition-colors"
            :class="promptIndex === i ? 'bg-accent' : 'hover:bg-accent'"
            @mouseenter="promptIndex = i"
            @click="insertPrompt(p)"
          >
            <BookMarked class="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
            <span class="block min-w-0 flex-1">
              <span class="block w-full truncate text-body text-popover-foreground">{{ promptLabel(p) }}</span>
              <span
                v-if="promptPreview(p)"
                class="block w-full truncate text-meta text-muted-foreground"
              >{{ promptPreview(p) }}</span>
            </span>
          </button>
        </div>
      </div>

      <!-- Run settings panel: engine / model / permission. -->
      <div
        v-if="settingsOpen"
        ref="settingsRoot"
        role="dialog"
        class="absolute bottom-full left-0 z-30 mb-2 w-80 max-w-full rounded-xl border border-border bg-popover p-3.5 shadow-xl shadow-black/20 flex flex-col gap-3.5"
        :aria-label="t('controller.composer.runSettings')"
        @keydown.esc.stop="settingsOpen = false"
        @pointerdown.stop
      >
        <!-- Engine segment -->
        <div v-if="hasPreStartEngine || hasHandoff" class="flex flex-col gap-2">
          <p class="text-2xs font-semibold uppercase tracking-wider text-muted-foreground">
            {{ t('controller.composer.engineSection') }}
          </p>
          <div
            v-if="hasPreStartEngine"
            role="radiogroup"
            :aria-label="t('controller.composer.engineSection')"
            class="grid grid-cols-2 gap-1 rounded-xl bg-muted p-0.5"
          >
            <button
              v-for="eng in ['claude', 'codex']"
              :key="eng"
              type="button"
              role="radio"
              :aria-checked="effectiveEngine === eng"
              :disabled="!canSwitchEngine"
              class="flex items-center justify-center gap-1.5 rounded-[9px] px-3 py-2 text-xs font-medium transition-all disabled:opacity-40 disabled:cursor-not-allowed"
              :class="effectiveEngine === eng
                ? 'bg-card shadow-sm font-semibold text-foreground'
                : 'text-muted-foreground hover:text-foreground'"
              @click="canSwitchEngine && eng !== effectiveEngine && emit('set-engine', eng)"
            >
              <span
                class="h-2 w-2 rounded-full flex-none"
                :class="eng === 'codex' ? 'bg-green-500' : 'bg-primary'"
              />
              {{ eng === 'codex' ? 'Codex' : 'Claude' }}
            </button>
          </div>
          <p v-if="canSwitchEngine" class="text-2xs text-muted-foreground leading-snug">
            {{ t('controller.composer.engineHint') }}
          </p>
          <div
            v-else-if="hasHandoff"
            class="flex items-center justify-between gap-2 rounded-lg border border-dashed border-border px-3 py-2 text-xs"
          >
            <span class="text-muted-foreground">
              {{ t('controller.composer.engineHandoffRow', { engine: effectiveEngine === 'codex' ? 'Claude' : 'Codex' }) }}
            </span>
            <button
              type="button"
              class="text-primary font-semibold cursor-pointer whitespace-nowrap"
              :disabled="running"
              @click="settingsOpen = false; emit('handoff', handoffTarget)"
            >
              {{ t('controller.composer.engineHandoffLink', { engine: effectiveEngine === 'codex' ? 'Claude' : 'Codex' }) }}
            </button>
          </div>
        </div>

        <!-- Model chips -->
        <div v-if="hasSettingsDriven && runId" class="flex flex-col gap-2">
          <div class="flex items-baseline gap-2">
            <p class="text-2xs font-semibold uppercase tracking-wider text-muted-foreground">
              {{ t('controller.composer.modelSection') }}
            </p>
            <span class="text-2xs text-muted-foreground">{{ t('controller.composer.modelNote') }}</span>
          </div>
          <div role="radiogroup" :aria-label="t('controller.composer.modelSection')" class="flex flex-wrap gap-1.5">
            <button
              type="button"
              role="radio"
              :aria-checked="!modelPin"
              class="inline-flex items-center gap-1 min-h-[40px] rounded-full border px-2.5 py-1 text-xs cursor-pointer transition-colors"
              :class="!modelPin ? 'bg-primary border-primary text-primary-foreground' : 'border-border bg-card hover:bg-muted'"
              @click="emit('select-model-pin', null)"
            >
              {{ t('controller.composer.modelDefault').split(' (')[0] }}
              <span v-if="settingsDefaultModel" class="opacity-70">
                {{ shortModelLabel(settingsDefaultModel) }}
              </span>
            </button>
            <button
              v-for="opt in modelChipOptions"
              :key="opt.value"
              type="button"
              role="radio"
              :aria-checked="modelPin === opt.value"
              :title="opt.value"
              class="min-h-[40px] rounded-full border px-2.5 py-1 text-xs cursor-pointer transition-colors"
              :class="modelPin === opt.value ? 'bg-primary border-primary text-primary-foreground' : 'border-border bg-card hover:bg-muted'"
              @click="emit('select-model-pin', opt.value)"
            >
              {{ shortModelLabel(opt.value) }}
            </button>
          </div>
        </div>

        <!-- Non-settings-driven: read-only note -->
        <div v-else-if="!hasSettingsDriven" class="text-2xs text-muted-foreground">
          {{ t('controller.composer.settingsDrivenNote') }}
        </div>

        <!-- Permission chips -->
        <div class="flex flex-col gap-2">
          <p class="text-2xs font-semibold uppercase tracking-wider text-muted-foreground">
            {{ t('controller.composer.permissionSection') }}
          </p>
          <div role="radiogroup" :aria-label="t('controller.composer.permissionSection')" class="flex flex-wrap gap-1.5">
            <button
              v-for="chip in permChips"
              :key="chip.value"
              type="button"
              role="radio"
              :aria-checked="permissionMode === chip.value"
              class="min-h-[40px] rounded-full border px-2.5 py-1 text-xs cursor-pointer transition-colors"
              :class="permissionMode === chip.value ? 'bg-primary border-primary text-primary-foreground' : 'border-border bg-card hover:bg-muted'"
              @click="emit('update:permissionMode', chip.value)"
            >
              {{ chip.label }}
            </button>
          </div>
        </div>

        <!-- Footer -->
        <div class="flex items-center border-t border-border/60 pt-2.5 text-2xs text-muted-foreground">
          <button
            v-if="isCustom"
            type="button"
            class="cursor-pointer hover:text-foreground transition-colors"
            @click="resetToDefaults"
          >
            {{ t('controller.composer.footerReset') }}
          </button>
          <span v-else>{{ t('controller.composer.footerFollowing') }}</span>
        </div>
      </div>

      <!-- Prompt field: text from the left edge, ONE 44px button on the right. -->
      <div class="ui-field relative flex items-end gap-1 rounded-2xl border border-input-border bg-background pr-0.5 focus-within:ring-1 focus-within:ring-ring transition-colors">
        <textarea
          ref="composerEl"
          v-model="text"
          rows="1"
          :placeholder="placeholder"
          class="block min-w-0 flex-1 resize-none bg-transparent py-[11px] pl-3.5 pr-1 text-xs leading-5 font-mono focus:outline-none placeholder:overflow-hidden placeholder:text-ellipsis placeholder:whitespace-nowrap"
          :disabled="sending"
          @keydown="onKeydown"
          @input="onInput"
          @click="onInput"
          @compositionend="onInput"
          @paste="onComposerPaste"
          @focus="onComposerFocus"
          @blur="onComposerBlur"
        />

        <div ref="actionRoot" class="relative shrink-0 self-end pb-px">
          <!-- One-time hint: Send also holds the menu. -->
          <p
            v-if="holdHint"
            class="pointer-events-none absolute bottom-full right-0 mb-2 whitespace-nowrap rounded-md border border-border bg-popover px-2.5 py-1.5 text-meta text-popover-foreground shadow-md"
            role="status"
          >
            {{ t('controllerSession.menu.holdHint') }}
          </p>
          <!-- pointerdown.prevent keeps the prompt focused (and the keyboard up). -->
          <Button
            v-if="buttonMode === 'send'"
            size="icon"
            class="composer-action h-11 w-11 rounded-full"
            :disabled="primaryDisabled"
            :title="sendLabel"
            :aria-label="sendLabel"
            aria-haspopup="menu"
            @pointerdown.prevent="onActionPressStart"
            @pointerup="onActionRelease"
            @pointercancel="onActionCancel"
            @pointerleave="onActionRelease"
            @contextmenu.prevent
            @click="onActionClick"
          >
            <ArrowUp class="h-5 w-5" :stroke-width="2.25" />
          </Button>
          <Button
            v-else
            size="icon"
            variant="ghost"
            class="composer-action relative h-11 w-11 rounded-full"
            :title="t('controllerSession.menu.title')"
            :aria-label="t('controllerSession.menu.title')"
            aria-haspopup="menu"
            :aria-expanded="menuOpen"
            @pointerdown.prevent="longPress.reset()"
            @click="onActionClick"
          >
            <!-- Running: a spinning ring around "⋯". -->
            <span
              v-if="running"
              class="pointer-events-none absolute inset-1 rounded-full border-2 border-primary/25 border-t-primary animate-spin"
              aria-hidden="true"
            />
            <MoreHorizontal class="h-5 w-5" :stroke-width="2" />
          </Button>
        </div>
      </div>

      <!-- Settings trigger chip: tap to open run settings panel. -->
      <div
        v-if="hasSettingsDriven || hasPreStartEngine"
        class="flex items-center gap-2 mt-1.5"
      >
        <button
          type="button"
          data-testid="settings-chip"
          class="inline-flex items-center gap-1.5 h-9 min-h-[40px] rounded-full border border-border bg-card/80 px-3 text-xs font-medium hover:bg-muted cursor-pointer transition-colors"
          :aria-expanded="settingsOpen"
          :aria-haspopup="'dialog'"
          @pointerdown.prevent
          @click="settingsOpen = !settingsOpen; if (settingsOpen) { promptsOpen = false; menuOpen = false }"
        >
          <span
            class="h-2 w-2 rounded-full flex-none"
            :class="effectiveEngine === 'codex' ? 'bg-green-500' : 'bg-primary'"
          />
          <span>{{ badgeLabel }}</span>
          <span
            v-if="isCustom"
            class="h-1.5 w-1.5 rounded-full bg-primary flex-none"
            :title="'Custom settings'"
          />
          <ChevronDown
            class="h-3 w-3 text-muted-foreground ml-0.5"
            :stroke-width="2.5"
            :class="settingsOpen ? 'rotate-180' : ''"
            style="transition: transform 0.15s"
          />
        </button>
      </div>
    </div>

    <!-- Editing an older message over an unsent draft. -->
    <ControllerConfirmDialog
      :open="pendingReplace !== null"
      :title="t('controllerSession.replaceDraft.title')"
      :message="t('controllerSession.replaceDraft.message')"
      :confirm-label="t('controllerSession.replaceDraft.replace')"
      :cancel-label="t('controllerSession.replaceDraft.keep')"
      @confirm="confirmReplace"
      @cancel="pendingReplace = null"
    />
  </div>
</template>
