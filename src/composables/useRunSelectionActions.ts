// What a text selection in the run's output offers: a floating "Translate"
// button (TranslatePopover, the one-shot `translate_text` command) and quick
// captures as a note / todo filed under this project and run — the capture
// opens in the standalone item window, so this screen keeps its state.
import { computed, ref, type Ref } from 'vue'
import { invoke } from '@/lib/tauri'
import type { Project } from '@/stores/projects'
import type { RunRecord } from '@/stores/runs'
import { useAppSettingsStore } from '@/stores/appSettings'
import { openItemCreate, type ItemKind } from '@/lib/itemWindow'

export function useRunSelectionActions(deps: {
  convEl: Readonly<Ref<HTMLElement | null>>
  projectId: Readonly<Ref<string>>
  project: Readonly<Ref<Project | undefined>>
  currentRunId: Readonly<Ref<string | null>>
  currentRun: Readonly<Ref<RunRecord | undefined>>
}) {
  const { convEl, projectId, project, currentRunId, currentRun } = deps
  const appSettings = useAppSettingsStore()

  // ── Translate selection ─────────────────────────────────────────────────────
  // Drag-selecting text inside the AI-result output (live or history) surfaces a
  // small floating "Dịch" button; clicking it opens a TranslatePopover that calls
  // the one-shot `translate_text` backend command. Detection is a window mouseup
  // listener that checks the selection lands inside the output/history container.
  const translateTrigger = ref<{ text: string; x: number; y: number } | null>(null)
  const activeTranslation = ref<{ text: string; x: number; y: number } | null>(null)
  const defaultTranslateLang = computed(() => appSettings.settings?.translate_target_lang || 'vi')

  function clearTranslateTrigger() {
    translateTrigger.value = null
  }

  function nodeInOutput(node: Node | null): boolean {
    if (!node) return false
    return !!convEl.value?.contains(node)
  }

  function onSelectionMouseUp() {
    const sel = window.getSelection()
    if (!sel || sel.isCollapsed) { translateTrigger.value = null; return }
    const text = sel.toString().trim()
    if (text.length < 2) { translateTrigger.value = null; return }
    if (!nodeInOutput(sel.anchorNode) && !nodeInOutput(sel.focusNode)) {
      translateTrigger.value = null
      return
    }
    let rect: DOMRect | null = null
    try { rect = sel.getRangeAt(0).getBoundingClientRect() } catch { rect = null }
    if (!rect || (rect.width === 0 && rect.height === 0)) { translateTrigger.value = null; return }
    translateTrigger.value = { text, x: rect.left, y: rect.bottom + 6 }
    // Warm the translation sidecar now, while the user reaches for the button, so
    // the first translation isn't paying Node/SDK cold-start.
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

  // ── Quick capture from a run ────────────────────────────────────────────────
  // Jotting a thought down mid-run must not cost the user this screen: the capture
  // opens in the standalone item window (its own OS window, so no route change and
  // no overlay — the stream keeps its scroll and every open panel survives),
  // pre-filed under this project and run.
  function captureContext() {
    return { projectId: projectId.value, runId: currentRunId.value }
  }

  function openQuickCapture(kind: ItemKind) {
    openItemCreate(kind, captureContext())
  }

  /** Turn the current output selection into a pre-filled note. */
  function captureSelectionAsNote() {
    const trigger = translateTrigger.value
    if (!trigger) return
    openItemCreate('note', captureContext(), {
      title: currentRun.value?.title ?? project.value?.name ?? '',
      content: trigger.text,
    })
    translateTrigger.value = null
  }

  /** Turn the current output selection into a pre-filled todo. */
  function captureSelectionAsTodo() {
    const trigger = translateTrigger.value
    if (!trigger) return
    openItemCreate('todo', captureContext(), { content: trigger.text })
    translateTrigger.value = null
  }

  return {
    translateTrigger,
    activeTranslation,
    defaultTranslateLang,
    clearTranslateTrigger,
    onSelectionMouseUp,
    openTranslate,
    closeTranslate,
    openQuickCapture,
    captureSelectionAsNote,
    captureSelectionAsTodo,
  }
}
