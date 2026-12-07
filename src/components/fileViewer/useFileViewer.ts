import { useZoomPan } from './composables/useZoomPan'
import { usePdf } from './composables/usePdf'
import { ref, computed, watch, onMounted, onUnmounted, nextTick } from 'vue'
import { useI18n } from 'vue-i18n'
import { convertFileSrc } from '@tauri-apps/api/core'
import { openPath, openUrl, revealItemInDir } from '@tauri-apps/plugin-opener'
import type MarkdownIt from 'markdown-it'
import { useFileTreeStore } from '@/stores/fileTree'
import { usePrompt } from '@/composables/usePrompt'
import { useToast } from '@/composables/useToast'
import type { FileTarget } from '@/lib/fileActions'
import { invoke } from '@/lib/tauri'
import { useRunsStore } from '@/stores/runs'
import { useProjectsStore } from '@/stores/projects'
import { useAppSettingsStore } from '@/stores/appSettings'
import { useImageCompareStore } from '@/stores/imageCompare'
import { applyMermaidFence } from '@/lib/mermaid'
import { matchProjectFile, parseLineRef, decorateFileLinks, resolveRelativeLink } from '@/lib/fileLinks'
import { splitFrontmatter, frontmatterHtml } from '@/lib/markdownFrontmatter'


import { classify, isMacPlatform, type FileProbe, type RendererId } from '@/lib/fileKind'
import { needsContent } from './registry'

export type RendererMenuItem = { id: string; label: string; action: () => void }
export interface ViewerProps { projectPath: string; path: string; line: number | null; canCompare: boolean }
export type ViewerEmit = { (event: 'open-file', path: string, line: number | null, newWindow: boolean): void; (event: 'open-url', url: string): void; (event: 'renamed', path: string): void; (event: 'deleted'): void }

const encodingChoices = new Map<string, string>()
const encodings = ['UTF-8', 'Shift_JIS', 'EUC-JP', 'ISO-2022-JP', 'UTF-16LE', 'UTF-16BE', 'windows-1252', 'windows-1258', 'GBK', 'Big5', 'EUC-KR']

export function useFileViewer(props: ViewerProps, emit: ViewerEmit) {
const { t } = useI18n()
const { prompt } = usePrompt()
const { toast } = useToast()
const runsStore = useRunsStore()
const fileTree = useFileTreeStore()
const projectsStore = useProjectsStore()
const appSettings = useAppSettingsStore()
const imageCompare = useImageCompareStore()

// Start a side-by-side comparison from this image; the compare host then prompts
// for the second image (via picker or a right-click in the file tree).
function startCompare() {
  imageCompare.selectFirst(props.projectPath, curPath.value)
}

// What the shared ⋯ menu acts on: always this file.
const menuTarget = computed<FileTarget | null>(() =>
  curPath.value
    ? { path: curPath.value, name: curPath.value.split('/').pop() || curPath.value, isDir: false }
    : null,
)

/**
 * Rename from the menu.
 *
 * The explorer renames inline in the row it owns; this window has no row, so it
 * asks. Either way the file moves, and the host is told to follow it.
 */
async function promptRename(target: FileTarget) {
  const name = await prompt({
    title: t('files.tree.rename'),
    label: t('files.tree.fileNameLabel'),
    initialValue: target.name,
    confirmLabel: t('files.tree.rename'),
  })
  if (!name || name === target.name) return
  try {
    const next = await fileTree.rename(props.projectPath, target.path, name)
    emit('renamed', next)
  } catch (e) {
    toast.error(String(e))
  }
}

// ── File-type classification ──────────────────────────────────────────────
type FileKind = 'text' | 'image' | 'video' | 'audio' | 'pdf' | 'other'
// ── Viewer state ──────────────────────────────────────────────────────────
const probe = ref<FileProbe | null>(null)
const selectedRenderer = ref<RendererId>('code')
// Renderers can register actions while mounted; switching renderer or file clears them.
const rendererMenuItems = ref<RendererMenuItem[]>([])
function setRendererMenuItems(items: RendererMenuItem[]) {
  rendererMenuItems.value = items
}
const curPath = ref('')
const navigationPath = ref<string | null>(null)
const archiveStack = ref<{ path: string; forced: boolean }[]>([])
const forcedArchive = ref(false)
const openedGzip = new Set<string>()
const rendererVersion = ref(0)

function openArchiveFile(path: string) {
  archiveStack.value.push({ path: curPath.value, forced: forcedArchive.value })
  navigationPath.value = path
  forcedArchive.value = false
  void load()
}

function backToArchive() {
  const previous = archiveStack.value.pop()
  if (!previous) return
  navigationPath.value = previous.path
  forcedArchive.value = previous.forced
  void load()
}

function viewAsArchive() {
  forcedArchive.value = true
  selectedRenderer.value = 'archive'
  kind.value = 'other'
  mode.value = 'preview'
  error.value = null
  truncated.value = false
  rendererVersion.value++
}

function claimGzip(path: string) {
  if (openedGzip.has(path)) return false
  openedGzip.add(path)
  return true
}

const curLine = ref<number | null>(null)
const content = ref('')
const truncated = ref(false)
const loading = ref(false)
const error = ref<string | null>(null)
const reloading = ref(false)
const kind = ref<FileKind>('text')
const assetUrl = ref('')
const fileEncoding = ref('')
const encodingConfident = ref(true)
const htmlRevision = ref(0)
const encodingOptions = computed(() => {
  const labels = encodings.includes(fileEncoding.value) || !fileEncoding.value
    ? encodings : [fileEncoding.value, ...encodings]
  return labels.map(value => ({ value, label: value }))
})
const encodingKey = () => JSON.stringify([props.projectPath, navigationPath.value ?? props.path])
interface EncodedFile { path: string; content: string; truncated: boolean; encoding: string; encodingConfident: boolean }
async function readEncoded(projectPath: string, filePath: string): Promise<EncodedFile> {
  return invoke<EncodedFile>('read_project_file', { projectPath, filePath, encoding: encodingChoices.get(encodingKey()) ?? null })
}
function applyEncoding(res: EncodedFile) {
  fileEncoding.value = res.encoding
  encodingConfident.value = res.encodingConfident
}

const absPath = ref('')
const bodyEl = ref<HTMLElement | null>(null)

// ── Image zoom / pan ─────────────────────────────────────────────────────────
// The image preview supports zooming (buttons or Ctrl/Cmd + wheel) and dragging
// to pan when zoomed in. State resets whenever a new file loads.
const { ZOOM_MIN, ZOOM_MAX, zoom, panning, imageNatural, imageBoxEl, imageBoxStyle, imageTransform, onImageLoad, onWindowResize, onImageWheel, onImageDblClick, onPanStart, onPanMove, onPanEnd, resetZoom, zoomIn, zoomOut, disconnect } = useZoomPan()
const { pdfPageCount, pdfLoading, pdfError, setPdfCanvas, setPdfTextLayer, destroyPdf, loadPdf, scheduleRenderPdf } = usePdf(zoom)

// Scroll container wrapping both preview and raw views — selection detection for
// the "Dịch" translate trigger is scoped to this element.
const viewerBodyEl = ref<HTMLElement | null>(null)

const lines = computed(() => content.value.split('\n'))
const isMarkdown = computed(() => selectedRenderer.value === 'markdown')
const isHtml = computed(() => selectedRenderer.value === 'html')
const isCsv = computed(() => selectedRenderer.value === 'csv')
// Markdown, HTML and CSV are text files that also offer a rendered view.
const previewable = computed(() => isMarkdown.value || isHtml.value || isCsv.value || ['notebook', 'structured', 'diff', 'svg', 'mermaid'].includes(selectedRenderer.value))

// ── CSV / TSV parsing ───────────────────────────────────────────────────────
// A small RFC 4180-style parser: it honours quoted fields (which may contain the
// delimiter, quotes escaped as "", and embedded newlines) so the rendered table
// matches what a spreadsheet would show. TSV files use a tab delimiter.
function parseDelimited(text: string, delimiter: string): string[][] {
  const rows: string[][] = []
  let row: string[] = []
  let field = ''
  let inQuotes = false
  let started = false
  const pushField = () => { row.push(field); field = '' }
  const pushRow = () => { pushField(); rows.push(row); row = []; started = false }
  for (let i = 0; i < text.length; i++) {
    const c = text[i]
    started = true
    if (inQuotes) {
      if (c === '"') {
        if (text[i + 1] === '"') { field += '"'; i++ }
        else inQuotes = false
      } else field += c
      continue
    }
    if (c === '"') inQuotes = true
    else if (c === delimiter) pushField()
    else if (c === '\n') pushRow()
    else if (c === '\r') { /* swallow CR, handled by the following LF */ }
    else field += c
  }
  // Flush the trailing field/row unless the file ends on a clean newline.
  if (started || field.length || row.length) pushRow()
  return rows
}

const csvRows = computed<string[][]>(() => {
  if (!isCsv.value || !content.value) return []
  const delimiter = /\.tsv$/i.test(curPath.value) ? '\t' : ','
  return parseDelimited(content.value, delimiter)
})
const csvColumnCount = computed(() =>
  csvRows.value.reduce((max, r) => Math.max(max, r.length), 0),
)
const mode = ref<'code' | 'preview'>('code')
watch([selectedRenderer, mode, () => props.path, () => props.projectPath], () => {
  rendererMenuItems.value = []
}, { flush: 'sync' })
// The HTML preview lives in an iframe, out of reach of the font-size control,
// the in-page search and the selection-translate trigger.
const htmlPreview = computed(() => isHtml.value && mode.value === 'preview')

// ── Inline editing (text / markdown only) ───────────────────────────────────
// Only plain-text/markdown files that loaded fully (not truncated, no error)
// may be edited in place. Media, binaries and oversized files stay read-only.
const editing = ref(false)
const editContent = ref('')
const saving = ref(false)
const saveError = ref<string | null>(null)
const editable = computed(() =>
  kind.value === 'text' && !['notebook', 'largeText'].includes(selectedRenderer.value) && !(isCsv.value && (probe.value?.size ?? 0) > 2 * 1024 * 1024) && !truncated.value && !error.value && !loading.value,
)
const dirty = computed(() => editing.value && editContent.value !== content.value)

function startEdit() {
  if (!editable.value) return
  editContent.value = content.value
  saveError.value = null
  editing.value = true
  // Markdown / HTML edits happen against the raw source, not the rendered preview.
  if (previewable.value) mode.value = 'code'
}

function cancelEdit() {
  editing.value = false
  saveError.value = null
}

async function saveEdit(asUtf8 = false) {
  if (saving.value || !editable.value) return
  saving.value = true
  saveError.value = null
  try {
    const encoding = asUtf8 ? 'UTF-8' : fileEncoding.value || null
    await invoke('write_project_file', { projectPath: props.projectPath, filePath: curPath.value, content: editContent.value, encoding })
    if (asUtf8) {
      fileEncoding.value = 'UTF-8'
      encodingConfident.value = true
      encodingChoices.set(encodingKey(), 'UTF-8')
    }
    content.value = editContent.value
    editing.value = false
    // The preview renders the file on disk, so it must re-fetch after a save.
    if (isHtml.value) htmlRevision.value++
  } catch (e) {
    saveError.value = String(e)
  } finally {
    saving.value = false
  }
}

// Adjustable font size (px) for text / markdown.
const fontSize = ref(13)
const FONT_MIN = 10
const FONT_MAX = 28
function bumpFontSize(delta: number) {
  fontSize.value = Math.max(FONT_MIN, Math.min(FONT_MAX, fontSize.value + delta))
}

// ── Markdown rendering (local instance, mirrors RunView) ────────────────────
const mdReady = ref(false)
let _md: MarkdownIt | null = null
let _sanitize: ((html: string) => string) | null = null
function escapeHtml(s: string): string {
  return s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
}
function renderText(md: string): string {
  if (!mdReady.value || !_md) return escapeHtml(md ?? '').replace(/\n/g, '<br/>')
  const html = _md.render(md ?? '')
  // html:true lets raw HTML through (needed for inline <svg> diagrams in docs),
  // so sanitize before v-html. DOMPurify's default config keeps SVG/MathML and
  // data-* attributes (so the mermaid placeholder survives) while stripping
  // <script>, event handlers and other XSS vectors — important because the app
  // runs with csp:null.
  return _sanitize ? _sanitize(html) : html
}
// A markdown file's preview: frontmatter split off into its own block, since
// markdown-it would turn it into a setext heading.
function renderMarkdownFile(md: string): string {
  const { frontmatter, body } = splitFrontmatter(md ?? '')
  // frontmatterHtml escapes every value, so it needs no sanitizing.
  return (frontmatter === null ? '' : frontmatterHtml(frontmatter)) + renderText(body)
}
async function loadMarkdown() {
  if (_md) return
  try {
    const [MarkdownIt, DOMPurify] = await Promise.all([
      import('markdown-it').then(m => m.default),
      import('dompurify').then(m => m.default),
    ])
    _md = new MarkdownIt({ html: true, linkify: true, typographer: true, breaks: true })
    applyMermaidFence(_md)
    _sanitize = (html: string) => DOMPurify.sanitize(html, { USE_PROFILES: { html: true, svg: true, svgFilters: true } })
    mdReady.value = true
  } catch {
    /* leave _md null; renderText falls back to escaped text */
  }
}

// ── Project file index (for clickable file links in markdown preview) ───────
const projectFileSet = ref<Set<string>>(new Set())
async function loadProjectFiles() {
  if (!props.projectPath) return
  try {
    const entries = await runsStore.listProjectFiles(props.projectPath)
    projectFileSet.value = new Set(entries.filter(e => !e.is_dir).map(e => e.path))
  } catch {
    projectFileSet.value = new Set()
  }
}
const vFileLinks = {
  mounted: (el: HTMLElement) => decorateFileLinks(el, (raw) => matchProjectFile(raw, projectFileSet.value)),
  updated: (el: HTMLElement) => decorateFileLinks(el, (raw) => matchProjectFile(raw, projectFileSet.value)),
}
function onProseClick(e: MouseEvent) {
  const target = e.target as HTMLElement
  const code = target.closest('code.file-link') as HTMLElement | null
  const fp = code?.getAttribute('data-file-path')
  const newWindow = e.metaKey || e.ctrlKey
  if (fp) { e.preventDefault(); emit('open-file', fp, null, newWindow); return }
  const anchor = target.closest('a') as HTMLAnchorElement | null
  if (anchor) {
    e.preventDefault()
    const href = anchor.getAttribute('href') ?? ''
    if (!href) return
    if (/^(https?:|mailto:)/i.test(href)) { emit('open-url', href); return }
    if (href.startsWith('#')) return
    void openLinkedFile(href, newWindow)
  }
}
// A markdown link is relative to the file it's in, so try that first; fall back
// to the loose project-wide match for links written as bare/partial paths. The
// file list is re-read first: it's loaded when the tab opens, so a file created,
// renamed or deleted since then would otherwise resolve to nothing or to a path
// that no longer exists.
async function openLinkedFile(href: string, newWindow: boolean) {
  await loadProjectFiles()
  const files = projectFileSet.value
  const rel = resolveRelativeLink(href, curPath.value || props.path)
  const path = rel && files.has(rel) ? rel : matchProjectFile(href.replace(/[#?].*$/, ''), files)
  if (path) emit('open-file', path, parseLineRef(href), newWindow)
}

// ── Syntax highlighting (shiki) for the raw text view ───────────────────────
type HlToken = { content: string; color?: string }
const highlightedLines = ref<HlToken[][] | null>(null)
const MAX_HIGHLIGHT_BYTES = 100_000
let highlightSeq = 0
async function refreshHighlight() {
  highlightedLines.value = null
  if (mode.value !== 'code') return
  const code = content.value
  if (!code || code.length > MAX_HIGHLIGHT_BYTES) return
  const lang = classify(curPath.value, probe.value).lang
  if (!lang) return
  const seq = ++highlightSeq
  await new Promise<void>(r => setTimeout(r, 0))
  if (highlightSeq !== seq) return
  try {
    const dark = document.documentElement.classList.contains('dark')
    const theme = dark ? 'github-dark' : 'github-light'
    const [{ createHighlighterCore }, { createJavaScriptRegexEngine }, { bundledLanguages }, { bundledThemes }] = await Promise.all([
      import('shiki/core'),
      import('shiki/engine/javascript'),
      import('shiki/langs'),
      import('shiki/themes'),
    ])
    if (highlightSeq !== seq) return
    const langLoader = bundledLanguages[lang as keyof typeof bundledLanguages]
    if (!langLoader) return
    const hl = await createHighlighterCore({
      themes: [bundledThemes[theme as keyof typeof bundledThemes]],
      langs: [langLoader],
      engine: createJavaScriptRegexEngine(),
    })
    const { tokens } = hl.codeToTokens(code, { lang, theme })
    hl.dispose()
    if (highlightSeq === seq) {
      highlightedLines.value = tokens.map((line) => line.map((t) => ({ content: t.content, color: t.color })))
    }
  } catch {
    /* unsupported language or load failure — fall back to plain text */
  }
}
watch([content, mode], refreshHighlight)

// ── Loading ─────────────────────────────────────────────────────────────────
function scrollToLine() {
  const line = curLine.value
  if (!line) return
  const el = bodyEl.value?.querySelector(`[data-line="${line}"]`) as HTMLElement | null
  el?.scrollIntoView({ block: 'center' })
}

// The asset:// protocol serves media by path, so the WebView caches it by URL
// and would re-show a stale image after the file changes on disk. Append a
// cache-busting query param so every (re)load forces a fresh fetch.
function mediaUrl(abs: string): string {
  return `${convertFileSrc(abs)}?v=${Date.now()}`
}

let loadSequence = 0
async function load() {
  const sequence = ++loadSequence
  const projPath = props.projectPath
  const path = navigationPath.value ?? props.path
  if (!projPath || !path) return
  const abs = path.startsWith('/') ? path : `${projPath}/${path}`
  curPath.value = path
  curLine.value = navigationPath.value ? null : props.line ?? null
  absPath.value = abs
  // Markdown / HTML / CSV open rendered by default unless a specific line was
  // requested (the line-numbered raw view is what can scroll to it).
  mode.value = /\.(md|markdown|mdx|html?|xhtml|csv|tsv)$/i.test(path) && !props.line ? 'preview' : 'code'
  error.value = null
  loading.value = true
  content.value = ''
  truncated.value = false
  assetUrl.value = ''
  fileEncoding.value = ''
  encodingConfident.value = true
  imageNatural.value = null
  resetZoom()
  editing.value = false
  saveError.value = null
  let fileProbe: FileProbe | null = null
  try { fileProbe = await invoke<FileProbe>('probe_file', { projectPath: projPath, filePath: path }) } catch { /* Preserve extension-only behavior when probing fails. */ }
  if (sequence !== loadSequence) return
  probe.value = fileProbe
  const classification = classify(path, fileProbe)
  selectedRenderer.value = forcedArchive.value ? 'archive' : classification.renderer
  mode.value = curLine.value ? 'code' : forcedArchive.value ? 'preview' : classification.defaultMode
  const renderer = selectedRenderer.value
  const k: FileKind = ['image', 'video', 'audio', 'pdf'].includes(renderer)
    ? renderer as FileKind
    : (needsContent[renderer] || renderer === 'largeText') ? 'text' : 'other'

  kind.value = k

  if (k !== 'pdf') destroyPdf()
  if (!needsContent[renderer]) {
    if (k !== 'other') assetUrl.value = mediaUrl(abs)
    if (k === 'pdf') loadPdf(assetUrl.value)
    loading.value = false
    return
  }

  if (classification.renderer === 'largeText' || (classification.renderer === 'csv' && (fileProbe?.size ?? 0) > 2 * 1024 * 1024)) {
    loading.value = false
    return
  }

  loading.value = true
  try {
    const res = await readEncoded(projPath, path)
    if (sequence !== loadSequence) return
    curPath.value = res.path
    applyEncoding(res)
    truncated.value = res.truncated
    // Never render a partial view for oversized files — the "too large" notice
    // plus an external-editor button replaces the misleadingly incomplete text.
    content.value = res.truncated ? '' : res.content
  } catch (e) {
    if (sequence === loadSequence) {
      if (String(e).includes('Binary file')) {
        selectedRenderer.value = isMacPlatform() ? 'quicklook' : 'hex'
        showFallback()
      } else {
        error.value = String(e)
      }
    }
  } finally {
    if (sequence === loadSequence) loading.value = false
  }
  if (sequence === loadSequence && !error.value && curLine.value) {
    await nextTick()
    scrollToLine()
  }
}

function showFallback() {
  destroyPdf()
  content.value = ''
  truncated.value = false
  kind.value = 'other'
}

async function fallbackToText() {
  const sequence = loadSequence
  kind.value = 'text'
  mode.value = 'code'
  loading.value = true
  try {
    const res = await readEncoded(props.projectPath, navigationPath.value ?? props.path)
    if (sequence !== loadSequence) return
    curPath.value = res.path
    applyEncoding(res)
    truncated.value = res.truncated
    content.value = res.truncated ? '' : res.content
  } catch (e) {
    if (sequence === loadSequence) {
      if (String(e).includes('Binary file')) {
        selectedRenderer.value = 'hex'
        showFallback()
      } else {
        error.value = String(e)
      }
    }
  } finally {
    if (sequence === loadSequence) loading.value = false
  }
}

async function changeEncoding(value: string) {
  if (editing.value) return
  encodingChoices.set(encodingKey(), value)
  await reload()
}

async function openHtmlInBrowser() {
  try {
    const url = await invoke<string>('preview_url', { projectPath: props.projectPath, filePath: navigationPath.value ?? props.path })
    await openUrl(url)
  } catch (e) {
    toast.error(String(e))
  }
}

function onOpenInApp() {
  if (absPath.value) openPath(absPath.value).catch(() => { /* opener unavailable */ })
}
function onRevealInFolder() {
  if (absPath.value) revealItemInDir(absPath.value).catch(() => { /* opener unavailable */ })
}
// This hook currently opens the file itself; the preview server can replace it later.
function onOpenInBrowser() {
  if (absPath.value) {
    void invoke('open_in_chrome', { path: absPath.value }).catch((e) => toast.error(String(e)))
  }
}
function onOpenInVscode() {
  if (absPath.value) projectsStore.openInVscode(absPath.value).catch(() => { /* VS Code unavailable */ })
}

// Re-read the file from disk, preserving the current view mode / font size /
// scroll position (unlike load(), which resets them on a fresh open).
async function reload() {
  const projPath = props.projectPath
  const path = navigationPath.value ?? props.path
  if (!projPath || !path || reloading.value) return
  if (!needsContent[selectedRenderer.value]) {
    // Self-loading renderers (archive, SQLite, hex, …) refresh by remounting.
    if (kind.value === 'other') rendererVersion.value++
    // Re-resolve the asset URL so updated media re-fetches from disk.
    if (kind.value !== 'other') assetUrl.value = mediaUrl(absPath.value)
    if (kind.value === 'pdf') loadPdf(assetUrl.value)
    return
  }
  reloading.value = true
  error.value = null
  editing.value = false
  saveError.value = null
  // Re-point the iframe at a fresh URL so the preview picks up the new content.
  if (isHtml.value) htmlRevision.value++
  // A file switch while this read is in flight starts a new load(); drop this
  // result so it cannot overwrite the newly opened file's state.
  const sequence = loadSequence
  try {
    const res = await readEncoded(projPath, path)
    if (sequence !== loadSequence) return
    curPath.value = res.path
    applyEncoding(res)
    truncated.value = res.truncated
    content.value = res.truncated ? '' : res.content
  } catch (e) {
    if (sequence !== loadSequence) return
    if (String(e).includes('Binary file')) {
      selectedRenderer.value = isMacPlatform() ? 'quicklook' : 'hex'
      showFallback()
    } else {
      error.value = String(e)
    }
  } finally {
    reloading.value = false
  }
}

// ── Translate selection ─────────────────────────────────────────────────────
// Drag-selecting text inside the file body (rendered markdown or raw source)
// surfaces a floating "Dịch" button; clicking it opens a TranslatePopover that
// calls the one-shot `translate_text` backend command. Mirrors RunView.
const translateTrigger = ref<{ text: string; x: number; y: number } | null>(null)
const activeTranslation = ref<{ text: string; x: number; y: number } | null>(null)
const defaultTranslateLang = computed(() => appSettings.settings?.translate_target_lang || 'vi')

function clearTranslateTrigger() {
  translateTrigger.value = null
}

function onSelectionMouseUp() {
  const sel = window.getSelection()
  if (!sel || sel.isCollapsed) { translateTrigger.value = null; return }
  const text = sel.toString().trim()
  if (text.length < 2) { translateTrigger.value = null; return }
  const container = viewerBodyEl.value
  if (!container || (!container.contains(sel.anchorNode) && !container.contains(sel.focusNode))) {
    translateTrigger.value = null
    return
  }
  let rect: DOMRect | null = null
  try { rect = sel.getRangeAt(0).getBoundingClientRect() } catch { rect = null }
  if (!rect || (rect.width === 0 && rect.height === 0)) { translateTrigger.value = null; return }
  translateTrigger.value = { text, x: rect.left, y: rect.bottom + 6 }
  // Warm the translation sidecar while the user reaches for the button.
  void invoke('prewarm_translate').catch(() => {})
}

function openTranslate() {
  const t = translateTrigger.value
  if (!t) return
  activeTranslation.value = { ...t }
  translateTrigger.value = null
}

function closeTranslate() {
  activeTranslation.value = null
}

// A new file replaces the body content — drop any stale translate UI.
watch(() => [props.projectPath, props.path], () => {
  clearTranslateTrigger()
  closeTranslate()
})

// ── In-page search (Cmd/Ctrl+F) ─────────────────────────────────────────────
// Full-document find across the rendered body (markdown preview or raw source).
// Uses the CSS Custom Highlight API so matches are painted without mutating the
// DOM — this coexists with v-html re-renders and the shiki token spans. Falls
// back to a no-op highlight (still counts/scrolls) where the API is missing.
const HL_SUPPORTED = typeof CSS !== 'undefined' && 'highlights' in CSS
const searchOpen = ref(false)
const searchQuery = ref('')
const searchInputEl = ref<HTMLInputElement | null>(null)
const matchCount = ref(0)
const currentMatch = ref(0) // 1-based; 0 when there are no matches
const MAX_MATCHES = 5000
let searchRanges: Range[] = []
let largeMatches: { line: number; col: number }[] = []
let largeSearchSequence = 0
let scrollLargeLine: ((line: number) => void) | null = null
function registerLargeScroll(handler: ((line: number) => void) | null) { scrollLargeLine = handler }
function isLargeSearch() { return selectedRenderer.value === 'largeText' || (isCsv.value && mode.value === 'code' && (probe.value?.size ?? 0) > 2 * 1024 * 1024) }

// Collect visible text nodes inside the body, skipping the line-number gutter
// (marked `.search-skip`) so its digits don't pollute results.
function collectTextNodes(root: HTMLElement): Text[] {
  const nodes: Text[] = []
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT, {
    acceptNode(node) {
      if (!node.nodeValue || !node.nodeValue.trim()) return NodeFilter.FILTER_REJECT
      const parent = (node.parentElement as HTMLElement | null)
      if (parent?.closest('.search-skip')) return NodeFilter.FILTER_REJECT
      return NodeFilter.FILTER_ACCEPT
    },
  })
  let n = walker.nextNode()
  while (n) { nodes.push(n as Text); n = walker.nextNode() }
  return nodes
}

function clearHighlights() {
  if (!HL_SUPPORTED) return
  CSS.highlights.delete('file-search')
  CSS.highlights.delete('file-search-current')
}

function paintHighlights() {
  if (!HL_SUPPORTED) return
  clearHighlights()
  if (!searchRanges.length) return
  CSS.highlights.set('file-search', new Highlight(...searchRanges))
  const cur = searchRanges[currentMatch.value - 1]
  if (cur) {
    const curHl = new Highlight(cur)
    curHl.priority = 1
    CSS.highlights.set('file-search-current', curHl)
  }
}

async function runSearch() {
  const sequence = ++largeSearchSequence
  if (isLargeSearch()) {
    clearHighlights()
    largeMatches = []
    if (searchQuery.value) {
      try {
        const matches = await invoke<{ line: number; col: number }[]>('search_file', { projectPath: props.projectPath, filePath: curPath.value, query: searchQuery.value, regex: false, caseSensitive: false, limit: MAX_MATCHES })
        if (sequence !== largeSearchSequence) return
        largeMatches = matches
      } catch { if (sequence !== largeSearchSequence) return }
    }
    matchCount.value = largeMatches.length
    currentMatch.value = largeMatches.length ? 1 : 0
    scrollToMatch()
    return
  }
  searchRanges = []
  const q = searchQuery.value
  const root = viewerBodyEl.value
  if (!q || !root) {
    matchCount.value = 0
    currentMatch.value = 0
    clearHighlights()
    return
  }
  const needle = q.toLowerCase()
  const nodes = collectTextNodes(root)
  for (const node of nodes) {
    const hay = (node.nodeValue ?? '').toLowerCase()
    let from = 0
    let idx = hay.indexOf(needle, from)
    while (idx !== -1) {
      const range = document.createRange()
      range.setStart(node, idx)
      range.setEnd(node, idx + needle.length)
      searchRanges.push(range)
      if (searchRanges.length >= MAX_MATCHES) break
      from = idx + needle.length
      idx = hay.indexOf(needle, from)
    }
    if (searchRanges.length >= MAX_MATCHES) break
  }
  matchCount.value = searchRanges.length
  currentMatch.value = searchRanges.length ? 1 : 0
  paintHighlights()
  scrollToMatch()
}

function rendererReady() {
  if (searchOpen.value) void nextTick(runSearch)
}

function scrollToMatch() {
  if (isLargeSearch()) { const match = largeMatches[currentMatch.value - 1]; if (match) scrollLargeLine?.(match.line); return }
  const range = searchRanges[currentMatch.value - 1]
  if (!range) return
  const el = (range.startContainer.parentElement as HTMLElement | null)
  el?.scrollIntoView({ block: 'center', inline: 'nearest' })
}

function gotoMatch(delta: number) {
  if (!matchCount.value) return
  currentMatch.value = ((currentMatch.value - 1 + delta + matchCount.value) % matchCount.value) + 1
  paintHighlights()
  scrollToMatch()
}

function openSearch() {
  searchOpen.value = true
  nextTick(() => {
    searchInputEl.value?.focus()
    searchInputEl.value?.select()
    if (searchQuery.value) runSearch()
  })
}

function closeSearch() {
  searchOpen.value = false
  clearHighlights()
}

// Debounced re-search as the user types.
let searchTimer: ReturnType<typeof setTimeout> | null = null
watch(searchQuery, () => {
  if (searchTimer) clearTimeout(searchTimer)
  searchTimer = setTimeout(() => nextTick(runSearch), 120)
})

// Content or view mode changed while search is open — recompute against the new
// DOM (old Range objects point at detached nodes).
watch([content, mode, editing], () => {
  if (!searchOpen.value) return
  // Nothing in the parent document to search once the iframe preview takes over.
  if (htmlPreview.value) { closeSearch(); return }
  nextTick(runSearch)
})

const rootEl = ref<HTMLElement | null>(null)

/**
 * ⌘F belongs to one viewer: several can be mounted in the main window (file
 * tabs kept alive, a file in each half of a split). A hidden one never takes
 * it; with two on screen, the one holding focus does (else the first).
 */
function ownsShortcuts(): boolean {
  const el = rootEl.value
  if (!el || !el.isConnected || el.getClientRects().length === 0) return false
  // Split main window: typing in the other half isn't for this viewer.
  const pane = el.closest('[data-pane]')
  const focusPane = document.activeElement?.closest('[data-pane]')
  if (pane && focusPane && focusPane !== pane) return false
  const visible = [...document.querySelectorAll<HTMLElement>('[data-file-viewer]')].filter(
    (v) => v.getClientRects().length > 0,
  )
  if (visible.length <= 1) return true
  const focused = visible.find((v) => v.contains(document.activeElement))
  return focused ? focused === el : visible[0] === el
}

function onSearchKeydown(e: KeyboardEvent) {
  if (!ownsShortcuts()) return
  if ((e.metaKey || e.ctrlKey) && (e.key === 'f' || e.key === 'F')) {
    e.preventDefault()
    openSearch()
  } else if (e.key === 'Escape' && searchOpen.value) {
    e.preventDefault()
    closeSearch()
  }
}

// A new file replaces the body — reset search state.
watch(() => [props.projectPath, props.path], () => {
  searchQuery.value = ''
  closeSearch()
})

onMounted(() => {
  loadMarkdown()
  loadProjectFiles()
  load()
  window.addEventListener('mouseup', onSelectionMouseUp)
  window.addEventListener('keydown', onSearchKeydown)
  window.addEventListener('resize', onWindowResize)
})
onUnmounted(() => {
  window.removeEventListener('mouseup', onSelectionMouseUp)
  window.removeEventListener('keydown', onSearchKeydown)
  window.removeEventListener('resize', onWindowResize)
  disconnect()
  clearHighlights()
  destroyPdf()
})
// Re-render the PDF at the new scale whenever the shared zoom changes.
watch(zoom, () => { if (kind.value === 'pdf') scheduleRenderPdf() })
watch(() => [props.projectPath, props.path, props.line], () => {
  navigationPath.value = null
  archiveStack.value = []
  forcedArchive.value = false
  openedGzip.clear()
  loadProjectFiles()
  load()
})


return {
  archiveStack,
  openArchiveFile,
  backToArchive,
  viewAsArchive,
  claimGzip,
  rendererVersion,
  t,
  fileEncoding,
  encodingConfident,
  encodingOptions,
  changeEncoding,
  htmlRevision,
  openHtmlInBrowser,
  promptRename,
  imageCompare,
  startCompare,
  menuTarget,
  curPath,
  curLine,
  content,
  truncated,
  loading,
  error,
  reloading,
  kind,
  assetUrl,
  absPath,
  bodyEl,
  ZOOM_MIN,
  ZOOM_MAX,
  zoom,
  panning,
  imageBoxEl,
  imageBoxStyle,
  imageTransform,
  onImageLoad,
  onImageWheel,
  onImageDblClick,
  onPanStart,
  onPanMove,
  onPanEnd,
  resetZoom,
  zoomIn,
  zoomOut,
  pdfPageCount,
  pdfLoading,
  pdfError,
  setPdfCanvas,
  setPdfTextLayer,
  scheduleRenderPdf,
  viewerBodyEl,
  lines,
  isMarkdown,
  isHtml,
  isCsv,
  previewable,
  csvRows,
  csvColumnCount,
  parseDelimited,
  mode,
  htmlPreview,
  editing,
  editContent,
  saving,
  saveError,
  editable,
  dirty,
  startEdit,
  cancelEdit,
  saveEdit,
  fontSize,
  FONT_MIN,
  FONT_MAX,
  bumpFontSize,
  renderMarkdownFile,
  vFileLinks,
  onProseClick,
  highlightedLines,
  onOpenInApp,
  onRevealInFolder,
  onOpenInVscode,
  reload,
  translateTrigger,
  activeTranslation,
  defaultTranslateLang,
  clearTranslateTrigger,
  openTranslate,
  closeTranslate,
  searchOpen,
  searchQuery,
  searchInputEl,
  matchCount,
  currentMatch,
  gotoMatch,
  openSearch,
  closeSearch,
  rootEl,
  probe,
  selectedRenderer,
  fallbackToText,
  showFallback,
  rendererReady,
  registerLargeScroll,
  rendererMenuItems,
  setRendererMenuItems,
  onOpenInBrowser,
}

}
