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
 *
 * While the run is running everything keeps working and a message can be sent
 * at any time (the Host hands it to the running session, as on the desktop):
 * Stop is always there, and Send joins it as soon as there is something to send.
 */
import { computed, inject, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  ArrowUp, BookMarked, ChevronDown, Clock, FileText, Maximize2, MessageSquare, Minimize2,
  Paperclip, Search, Square, X,
} from 'lucide-vue-next'
import { Button } from '@/components/ui'
import ControllerConfirmDialog from './ControllerConfirmDialog.vue'
import type { OutboxEntry } from '../outbox'
import {
  composerHeights,
  createTapConfirm,
  editNeedsConfirm,
  PHONE_STOP_CONFIRM_MS,
} from '@/lib/controllerComposer'
import { CAPTURE_KEY, type PhoneCaptureItem } from '../captureContext'
import { linkReference } from '@/lib/linkReference'

const { t } = useI18n()
import {
  effectiveModelOptions,
} from '@/lib/engineOptions'
import type { FetchedModel } from '@/lib/engineOptions'
import { shortModelLabel } from '@/lib/modelShortLabel'
import type { CmdAttachment, SavedPromptInfo, SlashCommand } from '../protocol'
import { promptLabel } from '@/lib/savedPrompts'
import { scoreMention } from '@/lib/runViewHelpers'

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
    /** True while the bound run is executing: Stop instead of Send, sending held until it ends. */
    running?: boolean
    /** Chat motion (the session view, unless reduced motion): Stop / Send fade
     * in with their icon turning into place (`composer-swap`, chat-motion.css). */
    motion?: boolean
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
  /** Whether the draft holds something, once the user has typed in this run
   * (not for a draft restored from storage): drives the prewarm. */
  draftChange: [hasDraft: boolean]
}>()

const MENTION_LIMIT = 50
const MAX_IMAGE_BYTES = 10 * 1024 * 1024

const text = ref('')
// The user typed or attached something in this run's draft (a restored
// draft alone asks nothing).
const typedHere = ref(false)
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
    typedHere.value = false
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

// ── capture sheet ─────────────────────────────────────────────────────────
const capture = inject(CAPTURE_KEY, null)
const capOpen = ref(false)
const capTab = ref<'note' | 'slack' | 'todo'>('note')
const capQuery = ref('')

const captureItems = computed((): PhoneCaptureItem[] => {
  const q = capQuery.value.trim().toLowerCase()
  const src = capTab.value === 'note' ? capture?.notes.value
    : capTab.value === 'slack' ? capture?.threads.value
    : capture?.todos.value
  if (!src) return []
  if (!q) return src.slice(0, 50)
  return src.filter((i) => i.title.toLowerCase().includes(q) || i.preview?.toLowerCase().includes(q)).slice(0, 50)
})

function pickCapture(item: PhoneCaptureItem): void {
  const kind = capTab.value === 'note' ? 'note' : capTab.value === 'slack' ? 'slack' : 'todo'
  const ref_ = linkReference(kind, item.id, kind !== 'todo' ? item.title : undefined)
  const cur = text.value
  const caret = Math.min(lastCaret ?? cur.length, cur.length)
  const before = cur.slice(0, caret)
  const after = cur.slice(caret)
  const sep = before.length && !/\n$/.test(before) ? '\n' : ''
  text.value = before + sep + ref_ + '\n' + after
  capOpen.value = false
  void capture?.link(kind, item.id)
  nextTick(() => { autoResize(); composerEl.value?.focus() })
}

function onToggleCapture(): void {
  if (!capOpen.value) capture?.refresh()
  capOpen.value = !capOpen.value
  if (capOpen.value) { settingsOpen.value = false; promptsOpen.value = false }
}

// One outside-tap handler for the popovers (saved prompts, run settings, capture):
// a tap inside any open popover keeps it open.
function onDocPointerDown(e: PointerEvent): void {
  const target = e.target as HTMLElement | null
  if (!target) return
  // The select's dropdown teleports outside our root, so clicking an option
  // would otherwise close the whole panel before the choice registers.
  if (target.closest('[data-app-select-dropdown]')) return
  if (promptsOpen.value && !promptsRoot.value?.contains(target)) promptsOpen.value = false
  if (settingsOpen.value && !settingsRoot.value?.contains(target)) settingsOpen.value = false
  // capOpen: close when tapping outside the capture sheet container. The capture
  // sheet itself has @pointerdown.stop, so tapping inside the sheet never reaches here.
  if (capOpen.value) capOpen.value = false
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
  // An attachment is a draft too (as on the desktop): it prewarms.
  typedHere.value = true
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
    typedHere.value = true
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

function onInput(e?: Event): void {
  if (e?.type === 'input') typedHere.value = true
  detectMention()
  detectSlash()
}

// ── primary action / labels ────────────────────────────────────────────────
const sendLabel = computed(() => {
  if (props.sending) return t('controller.composer.sending')
  return props.running ? t('run.sendLabelSend') : t('controller.composer.run')
})

const hasContent = computed(
  () => !!text.value.trim() || pendingImages.value.length > 0 || pendingFiles.value.length > 0,
)
watch([hasContent, typedHere], ([has, typed]) => {
  if (typed) emit('draftChange', has)
})

const primaryDisabled = computed(() => {
  // B6: `disabled` (disconnected) no longer blocks the button — the message
  // goes to the outbox and is sent on reconnect. Only `sending` (ack in flight)
  // disables the button, since a double-send is worse than a brief block.
  // A running session takes a follow-up only with content; a "Run" with no
  // content still triggers the default prompt on the host.
  return props.sending || (props.running && !hasContent.value)
})

const placeholder = computed(() => {
  if (stopArmed.value) return t('controller.composer.placeholderStopArmed')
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

// ── Stop button ───────────────────────────────────────────
const stopArmed = ref(false)
// Prevents a second cancel event when the user taps very quickly after confirm.
const stopping = ref(false)
const stopConfirm = createTapConfirm({
  onConfirm: () => { if (stopping.value) return; stopping.value = true; emit('cancel') },
  onChange: (armed) => { stopArmed.value = armed },
  ms: PHONE_STOP_CONFIRM_MS,
})
onUnmounted(() => stopConfirm.reset())
// Reset confirm state when the run changes (e.g. user navigated to a different run).
watch(() => props.runId, () => stopConfirm.reset())
watch(() => props.running, (running) => {
  if (!running) { stopConfirm.reset(); stopping.value = false }
})

function resetToDefaults(): void {
  if (props.modelPin) emit('select-model-pin', null)
  if (props.permissionMode !== '') emit('update:permissionMode', '')
  // Reset engine only when the run hasn't started and it actually differs from the Settings default.
  if (canSwitchEngine.value && props.settingsDefaultEngine && props.effectiveEngine !== props.settingsDefaultEngine) {
    emit('set-engine', null)
  }
}

const handoffTarget = computed(() => (props.effectiveEngine === 'codex' ? 'claude' : 'codex'))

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

      <!-- Capture sheet: notes / Slack threads / todos (above the composer). -->
      <div
        v-if="capOpen"
        class="absolute bottom-full left-0 right-0 mb-1 rounded-xl border border-border bg-popover shadow-lg z-30 flex flex-col overflow-hidden"
        style="max-height: 320px"
        @pointerdown.stop
      >
        <!-- Tab bar -->
        <div class="grid grid-cols-3 gap-0.5 bg-muted p-1 rounded-t-xl shrink-0">
          <button
            v-for="tab in (['note', 'slack', 'todo'] as const)"
            :key="tab"
            type="button"
            class="rounded-lg py-2 text-xs font-medium transition-colors cursor-pointer"
            :class="capTab === tab ? 'bg-card shadow-sm font-semibold text-foreground' : 'text-muted-foreground hover:text-foreground'"
            @click="capTab = tab; capQuery = ''"
          >
            {{ t(`controller.composer.capture${tab.charAt(0).toUpperCase() + tab.slice(1)}`) }}
          </button>
        </div>
        <!-- Search -->
        <div class="px-2 pt-1.5 pb-1 shrink-0">
          <input
            v-model="capQuery"
            type="text"
            class="w-full h-8 rounded-md border border-border bg-background px-2.5 text-xs placeholder:text-muted-foreground focus:outline-none focus:ring-1 focus:ring-ring"
            :placeholder="t('controller.composer.captureSearch')"
          />
        </div>
        <!-- Items list -->
        <div class="overflow-y-auto flex-1">
          <template v-if="captureItems.length">
            <button
              v-for="item in captureItems"
              :key="item.id"
              type="button"
              class="flex flex-col gap-0.5 w-full text-left px-3 py-2 hover:bg-muted/60 min-h-[44px] cursor-pointer"
              @click="pickCapture(item)"
            >
              <span class="text-[12.5px] font-semibold truncate text-foreground">{{ item.title }}</span>
              <span v-if="item.preview" class="text-[11px] text-muted-foreground truncate">{{ item.preview }}</span>
            </button>
          </template>
          <p v-else class="text-xs text-muted-foreground text-center py-4">{{ t('controller.composer.captureEmpty') }}</p>
        </div>
      </div>

      <!-- Saved prompt picker. -->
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

      <!-- Prompt field: text from the left edge, action button on the right. -->
      <div
        class="phone-composer-field ui-field relative flex items-end gap-1 rounded-2xl border border-input-border bg-background pr-0.5 focus-within:ring-1 focus-within:ring-ring transition-colors"
      >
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

        <!-- Action buttons: Stop while running, Send unless a running session has nothing to send -->
        <div class="relative flex shrink-0 self-end pb-px">
          <!-- Stop button (running) — spinning ring + square icon, tap-twice confirm -->
          <Transition name="composer-swap" :css="!!motion" enter-active-class="composer-swap-enter-active composer-swap--stop">
          <button
            v-if="running"
            type="button"
            class="relative h-11 w-11 rounded-full bg-transparent flex items-center justify-center cursor-pointer"
            :aria-label="stopArmed ? t('controllerSession.menu.stopConfirm') : t('controllerSession.menu.stop')"
            :aria-pressed="stopArmed"
            @pointerdown.prevent
            @click="stopConfirm.tap()"
          >
            <span
              v-if="!stopArmed"
              class="pointer-events-none absolute inset-1 rounded-full border-2 border-destructive/30 border-t-destructive animate-spin"
              aria-hidden="true"
            />
            <span
              v-else
              class="pointer-events-none absolute inset-1 rounded-full bg-destructive/20"
              aria-hidden="true"
            />
            <Square
              class="relative h-3.5 w-3.5 flex-none"
              :class="stopArmed ? 'text-destructive' : 'text-destructive'"
              fill="currentColor"
              :stroke-width="0"
            />
          </button>
          </Transition>
          <Transition name="composer-swap" :css="!!motion" enter-active-class="composer-swap-enter-active composer-swap--send">
          <Button
            v-if="!running || hasContent"
            size="icon"
            class="composer-action h-11 w-11 rounded-full"
            :disabled="primaryDisabled"
            :title="sendLabel"
            :aria-label="sendLabel"
            @pointerdown.prevent
            @click="submit()"
          >
            <ArrowUp class="h-5 w-5" :stroke-width="2.25" />
          </Button>
          </Transition>
        </div>
      </div>

      <!-- Toolbar row: model chip · spacer · attach · prompts · capture · expand -->
      <div class="flex items-center gap-1 mt-1.5">
        <!-- Model / engine chip (opens run-settings panel) -->
        <button
          v-if="hasSettingsDriven || hasPreStartEngine"
          type="button"
          data-testid="settings-chip"
          class="inline-flex items-center gap-1.5 h-9 min-h-[40px] rounded-full border border-border bg-card/80 px-2.5 text-xs font-medium hover:bg-muted cursor-pointer transition-colors min-w-0 flex-shrink truncate"
          :aria-expanded="settingsOpen"
          :aria-haspopup="'dialog'"
          @pointerdown.prevent
          @click="settingsOpen = !settingsOpen; if (settingsOpen) { promptsOpen = false; capOpen = false }"
        >
          <span
            class="h-2 w-2 rounded-full flex-none"
            :class="effectiveEngine === 'codex' ? 'bg-green-500' : 'bg-primary'"
          />
          <span class="truncate">{{ badgeLabel }}</span>
          <span
            v-if="isCustom"
            class="h-1.5 w-1.5 rounded-full bg-primary flex-none"
            :title="'Custom settings'"
          />
          <ChevronDown
            class="h-3 w-3 text-muted-foreground ml-0.5 flex-none"
            :stroke-width="2.5"
            :class="settingsOpen ? 'rotate-180' : ''"
            style="transition: transform 0.15s"
          />
        </button>

        <!-- Spacer -->
        <span class="flex-1" />

        <!-- Attach -->
        <span class="relative">
          <button
            type="button"
            :disabled="sending"
            class="h-10 w-10 rounded-xl border-0 bg-transparent flex items-center justify-center cursor-pointer text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-35 disabled:cursor-not-allowed"
            :aria-label="t('controller.composer.attach')"
            @click="fileInputEl?.click()"
          >
            <Paperclip class="h-5 w-5" :stroke-width="1.75" />
          </button>
          <span
            v-if="pendingImages.length + pendingFiles.length > 0"
            class="pointer-events-none absolute top-0.5 right-0.5 min-w-[14px] h-[14px] rounded-full bg-primary text-primary-foreground text-[9px] font-bold grid place-items-center px-0.5"
          >
            {{ pendingImages.length + pendingFiles.length }}
          </span>
        </span>

        <!-- Saved prompts -->
        <button
          v-if="savedPrompts.length"
          type="button"
          :disabled="sending"
          class="h-10 w-10 rounded-xl border-0 bg-transparent flex items-center justify-center cursor-pointer text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-35 disabled:cursor-not-allowed"
          :aria-label="t('controller.composer.savedPrompts')"
          @click="togglePrompts"
        >
          <BookMarked class="h-5 w-5" :stroke-width="1.75" />
        </button>

        <!-- Capture (notes / Slack / todos) -->
        <button
          v-if="capture?.available.value"
          type="button"
          :disabled="sending"
          class="h-10 w-10 rounded-xl border-0 bg-transparent flex items-center justify-center cursor-pointer text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-35 disabled:cursor-not-allowed"
          :aria-pressed="capOpen"
          :class="capOpen ? 'bg-muted text-foreground' : ''"
          :aria-label="t('controller.composer.captureInsert')"
          @click="onToggleCapture"
        >
          <MessageSquare class="h-5 w-5" :stroke-width="1.75" />
        </button>

        <!-- Expand / Collapse -->
        <button
          type="button"
          :disabled="sending"
          class="h-10 w-10 rounded-xl border-0 bg-transparent flex items-center justify-center cursor-pointer text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-35 disabled:cursor-not-allowed"
          :aria-pressed="composerExpanded"
          :aria-label="composerExpanded ? t('controllerSession.menu.collapse') : t('controllerSession.menu.expand')"
          @click="toggleExpand"
        >
          <component :is="composerExpanded ? Minimize2 : Maximize2" class="h-5 w-5" :stroke-width="1.75" />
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
