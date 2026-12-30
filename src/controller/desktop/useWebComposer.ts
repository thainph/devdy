/**
 * The web RunPane's composer state behind the shared RunComposer: the draft
 * (text and attached images, kept per session in the browser like the
 * desktop's), the `/` and `@` palettes, attachments read in the browser
 * (images go with the turn — PNG / JPEG / GIF / WebP, what the engines take;
 * any other file is uploaded to the Host first, when it takes uploads, and
 * attached by its path there, as the desktop attaches files), keys,
 * auto-resize, and the run-settings menu.
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch, type Ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { useChatDraftsStore } from '@/stores/chatDrafts'
import {
  composeFilePrompt,
  attachmentLimit,
  insertMention,
  isSendableImage,
  MAX_ATTACHMENT_BYTES,
  MAX_UPLOAD_BYTES,
  mentionAt,
  mentionMatches,
  slashMatches,
  slashQuery,
  turnMentions,
} from '@/lib/remoteDesktop/runComposer'
import { insertAtCaret } from '@/lib/insertAtCaret'
import { ComposerPrewarm } from '@/lib/composerPrewarm'
import type { RunMentionItem, RunPendingFile, RunPendingImage } from '@/lib/runViewTypes'
import type { RunAttachment, RunSource } from '@/lib/ports/run'

export { MAX_ATTACHMENT_BYTES, MAX_UPLOAD_BYTES }

interface PendingImage extends RunPendingImage {
  mime: string
  data: string
}
type PendingFile = RunPendingFile

export function useWebComposer(opts: {
  source: RunSource
  /** Where the draft is kept (a run id, or `new:<project>`). */
  draftKey: Readonly<Ref<string>>
  textarea: () => HTMLTextAreaElement | null
  notice: (msg: string) => void
  /** Upload a non-image file to the Host: its path there, or null (refused —
   * the callback says why). Absent / returning undefined: images only. */
  upload?: (name: string, dataBase64: string) => Promise<string | null> | undefined
}) {
  const { t } = useI18n()
  const drafts = useChatDraftsStore()
  const { source } = opts

  // ── the draft ──────────────────────────────────────────────────────────────
  let seq = 0
  const text = ref('')
  const images = ref<PendingImage[]>([])
  const files = ref<PendingFile[]>([])

  /** Put the draft kept under `key` into the composer. */
  function restore(key: string): void {
    const d = drafts.get(key)
    text.value = d.text
    images.value = d.images.map((i) => ({
      id: `att-${seq++}`,
      mime: i.media_type,
      data: i.data,
      url: `data:${i.media_type};base64,${i.data}`,
    }))
    files.value = d.files.map((f) => ({ id: `file-${seq++}`, name: f.name, path: f.path }))
  }
  function save(key: string): void {
    drafts.set(key, {
      text: text.value,
      images: images.value.map((i) => ({ media_type: i.mime, data: i.data })),
      files: files.value.map(({ name, path }) => ({ name, path })),
    })
  }

  restore(opts.draftKey.value)
  let restoring = false
  watch(opts.draftKey, (key, prev) => {
    if (prev) save(prev)
    restoring = true
    restore(key)
    slashOpen.value = false
    mentionOpen.value = false
    if (prev) prewarm.left(prev)
    typedHere = false
  })
  watch([text, images, files], () => {
    // Loading a draft is not an edit of it.
    if (restoring) {
      restoring = false
      return
    }
    save(opts.draftKey.value)
    typedHere = true
    updatePrewarm()
  }, { deep: true })

  // ── prewarm while typing (host feature `prewarm`) ───────────────────────────
  // As the desktop composer: typing a follow-up to a finished run asks the Host
  // to start its process now, so the send doesn't wait for the cold start. The
  // Host decides whether it may; an older Host is never asked.
  const prewarm = new ComposerPrewarm({
    prewarm: async (runId) => source.prewarm?.(runId),
    release: async (runId) => source.releasePrewarm?.(runId),
    setTimer: (fn, ms) => setTimeout(fn, ms),
    clearTimer: (h) => clearTimeout(h as ReturnType<typeof setTimeout>),
  })
  // Only the user's own edits ask: opening a run with a saved draft does not.
  let typedHere = false
  function updatePrewarm(): void {
    if (!typedHere) return
    const key = opts.draftKey.value
    prewarm.update({
      // A draft key that isn't a run's (`new:<project>`) has nothing to resume.
      runId: key && !key.startsWith('new:') ? key : null,
      hasDraft: !!text.value.trim() || images.value.length > 0 || files.value.length > 0,
      resumable: !source.running.value,
      permissionMode: source.selection.value.permissionMode || null,
    })
  }
  watch([() => source.selection.value.permissionMode, () => source.running.value], () => updatePrewarm())
  onBeforeUnmount(() => prewarm.dispose())

  // ── attachments ──────────────────────────────────────────────────────────────

  function read(file: File): Promise<string | null> {
    return new Promise((resolve) => {
      const reader = new FileReader()
      reader.onload = () => {
        const url = String(reader.result || '')
        const comma = url.indexOf(',')
        resolve(comma < 0 ? null : url.slice(comma + 1))
      }
      reader.onerror = () => resolve(null)
      reader.readAsDataURL(file)
    })
  }

  /** Files still on their way to the Host (sending waits for them). */
  const uploading = ref(0)

  async function addFile(file: File): Promise<void> {
    const limit = attachmentLimit(file.type)
    if (file.size > limit) {
      opts.notice(t('remoteRun.attach.tooLarge', { name: file.name, size: limit / 1024 / 1024 }))
      return
    }
    const key = opts.draftKey.value
    // Images go with a turn (the engines take them as image blocks); any
    // other file is uploaded and attached by its path on the Host.
    if (!isSendableImage(file.type)) {
      const data = await read(file)
      if (data === null || opts.draftKey.value !== key) return
      uploading.value++
      try {
        const pending = opts.upload?.(file.name, data)
        if (!pending) {
          opts.notice(t('remoteRun.attach.notImage', { name: file.name }))
          return
        }
        const path = await pending
        if (path && opts.draftKey.value === key && !files.value.some((f) => f.path === path)) {
          files.value.push({ id: `file-${seq++}`, name: file.name, path })
        }
      } finally {
        uploading.value--
      }
      return
    }
    const data = await read(file)
    // Read while the composer moved to another session: the file was meant for that one.
    if (data === null || opts.draftKey.value !== key) return
    const mime = file.type.toLowerCase()
    images.value.push({ id: `att-${seq++}`, mime, data, url: `data:${mime};base64,${data}` })
  }

  function addFiles(list: FileList | readonly File[] | null | undefined): void {
    for (const f of Array.from(list ?? [])) void addFile(f)
  }

  function removeImage(id: string): void {
    images.value = images.value.filter((i) => i.id !== id)
  }
  function removeFile(id: string): void {
    files.value = files.value.filter((f) => f.id !== id)
  }

  function onPaste(e: ClipboardEvent): void {
    const picked: File[] = []
    for (const item of e.clipboardData?.items ?? []) {
      if (item.kind === 'file' && item.type.startsWith('image/')) {
        const f = item.getAsFile()
        if (f) picked.push(f)
      }
    }
    if (!picked.length) return
    e.preventDefault()
    addFiles(picked)
  }

  // ── palettes ───────────────────────────────────────────────────────────────
  const slashOpen = ref(false)
  const slashText = ref('')
  const slashIndex = ref(0)
  const slashItems = computed(() => slashMatches(source.slashCommands.value, slashText.value))

  const mentionOpen = ref(false)
  const mentionQuery = ref('')
  const mentionStart = ref(0)
  const mentionIndex = ref(0)
  const mentionItems = computed<RunMentionItem[]>(() =>
    mentionMatches(source.projectFiles.value, mentionQuery.value).map((path) => ({ path, is_dir: false })),
  )

  function detect(): void {
    const el = opts.textarea()
    const value = el?.value ?? text.value
    const q = slashQuery(value)
    if (q !== null && source.slashCommands.value.length) {
      slashText.value = q
      slashIndex.value = 0
      slashOpen.value = true
    } else {
      slashOpen.value = false
    }
    const m = el ? mentionAt(value, el.selectionStart ?? value.length) : null
    if (!m) {
      mentionOpen.value = false
      return
    }
    const wasOpen = mentionOpen.value
    mentionStart.value = m.start
    mentionQuery.value = m.query
    mentionIndex.value = 0
    mentionOpen.value = true
    if (!wasOpen) source.requestFiles()
  }

  function placeCaret(pos: number): void {
    void nextTick(() => {
      const el = opts.textarea()
      if (!el) return
      el.focus()
      el.setSelectionRange(pos, pos)
    })
  }

  function selectSlash(name: string): void {
    text.value = `/${name}`
    slashOpen.value = false
    placeCaret(text.value.length)
  }

  function selectMention(item: RunMentionItem): void {
    const el = opts.textarea()
    const r = insertMention(text.value, mentionStart.value, el?.selectionStart ?? text.value.length, item.path)
    text.value = r.text
    mentionOpen.value = false
    placeCaret(r.caret)
  }

  /** Insert a block (a saved prompt, a picked reference) at the caret, or at
   * the end when the composer isn't focused, on its own line — the desktop's
   * `insertSavedPrompt`. Never sends: the user reviews it first. */
  function insertBlock(body: string): void {
    const el = opts.textarea()
    const cur = text.value
    const focused = !!el && document.activeElement === el
    const caret = focused ? (el.selectionStart ?? cur.length) : cur.length
    const { value, caret: pos } = insertAtCaret(cur, caret, body)
    text.value = value
    placeCaret(pos)
  }

  /** Put text in, replacing the draft's text. */
  function setText(value: string): void {
    text.value = value
    placeCaret(value.length)
  }

  /** Whether there is an unsent draft (text or attachments). */
  const hasDraft = computed(() => !!text.value.trim() || images.value.length > 0 || files.value.length > 0)

  /** Edit & resend: the message's text and images replace the whole draft. */
  function replaceDraft(value: string, imgs: readonly { media_type: string; data: string }[]): void {
    files.value = []
    images.value = imgs.map((i) => ({
      id: `att-${seq++}`,
      mime: i.media_type,
      data: i.data,
      url: `data:${i.media_type};base64,${i.data}`,
    }))
    setText(value)
  }

  function closePalettes(): void {
    slashOpen.value = false
    mentionOpen.value = false
  }

  // ── sending ─────────────────────────────────────────────────────────────────
  const hasContent = computed(() => !!text.value.trim() || images.value.length > 0 || files.value.length > 0)

  /** Send the draft. `overrideBudget`: the user chose to go on past the
   * over-budget warning. Returns true when the turn was accepted by the Host. */
  async function submit(extra: { overrideBudget?: boolean } = {}): Promise<boolean> {
    const attachments: RunAttachment[] = images.value.map((i) => ({ name: i.id, mime: i.mime, data_base64: i.data }))
    const key = opts.draftKey.value
    const sentImages = images.value
    const sentFiles = files.value
    // The turn borrows a prewarmed process, if any: it is not released.
    prewarm.sent(key)
    const ok = await source.sendTurn({
      // Attached files go in as their paths on the Host, as the desktop sends them.
      text: composeFilePrompt(text.value.trim(), sentFiles.map((f) => f.path), t('run.attachFileLabel')),
      mentions: turnMentions(text.value, source.projectFiles.value),
      attachments,
      overrideBudget: extra.overrideBudget,
    })
    if (!ok) return false
    if (opts.draftKey.value === key) {
      text.value = ''
      images.value = images.value.filter((i) => !sentImages.includes(i))
      files.value = files.value.filter((f) => !sentFiles.includes(f))
    }
    drafts.clear(key)
    closePalettes()
    return true
  }

  /** Arrow keys / Enter / Tab / Esc in the palettes; Enter sends. Returns
   * whether the key was handled. */
  function onKeydown(e: KeyboardEvent, send: () => void): void {
    if (e.isComposing || e.keyCode === 229) return
    const palette = slashOpen.value && slashItems.value.length
      ? { items: slashItems.value.length, index: slashIndex, pick: () => selectSlash(slashItems.value[slashIndex.value]) }
      : mentionOpen.value && mentionItems.value.length
        ? { items: mentionItems.value.length, index: mentionIndex, pick: () => selectMention(mentionItems.value[mentionIndex.value]) }
        : null
    if (palette) {
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault()
        const step = e.key === 'ArrowDown' ? 1 : -1
        palette.index.value = (palette.index.value + step + palette.items) % palette.items
        return
      }
      if ((e.key === 'Enter' && !e.shiftKey) || e.key === 'Tab') {
        e.preventDefault()
        palette.pick()
        return
      }
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        closePalettes()
        return
      }
    }
    if (e.key === 'Enter' && !e.shiftKey && !e.altKey) {
      e.preventDefault()
      send()
    }
  }

  // ── size ────────────────────────────────────────────────────────────────────
  const expanded = ref(false)
  function autoResize(): void {
    const el = opts.textarea()
    if (!el) return
    if (expanded.value) {
      el.style.height = `${Math.round(window.innerHeight * 0.6)}px`
      el.style.overflowY = 'auto'
      return
    }
    const maxPx = 180
    el.style.height = 'auto'
    el.style.height = `${Math.min(el.scrollHeight, maxPx)}px`
    el.style.overflowY = el.scrollHeight > maxPx ? 'auto' : 'hidden'
  }
  function toggleExpand(): void {
    expanded.value = !expanded.value
    void nextTick(() => {
      autoResize()
      opts.textarea()?.focus()
    })
  }
  watch(text, () => autoResize(), { flush: 'post' })

  // ── run settings menu ───────────────────────────────────────────────────────
  const settingsOpen = ref(false)
  let settingsRoot: () => HTMLElement | null = () => null
  function bindSettingsRoot(fn: () => HTMLElement | null): void {
    settingsRoot = fn
  }
  function onDocPointerDown(e: PointerEvent): void {
    if (!settingsOpen.value) return
    const target = e.target
    if (!(target instanceof Element)) return
    if (settingsRoot()?.contains(target)) return
    // An AppSelect's dropdown is teleported out of the menu.
    if (target.closest('[data-app-select-dropdown]')) return
    settingsOpen.value = false
  }
  onMounted(() => document.addEventListener('pointerdown', onDocPointerDown, true))
  onBeforeUnmount(() => {
    document.removeEventListener('pointerdown', onDocPointerDown, true)
    drafts.flush()
  })

  return {
    text,
    images,
    files,
    uploading,
    addFiles,
    removeImage,
    removeFile,
    onPaste,
    slashOpen,
    slashIndex,
    slashItems,
    mentionOpen,
    mentionIndex,
    mentionItems,
    detect,
    selectSlash,
    selectMention,
    closePalettes,
    setText,
    hasDraft,
    replaceDraft,
    insertBlock,
    hasContent,
    submit,
    onKeydown,
    expanded,
    toggleExpand,
    settingsOpen,
    bindSettingsRoot,
  }
}
