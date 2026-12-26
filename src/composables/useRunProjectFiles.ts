// The project's files as the run view uses them: the (cached, shallow) file
// list behind @-mentions and inline file links, and opening a file — as a tab,
// beside the session while split, or in its own window on ⌘/Ctrl-click.
import { computed, ref, shallowRef, type Ref } from 'vue'
import { openUrl } from '@tauri-apps/plugin-opener'
import type { Project } from '@/stores/projects'
import { useRunsStore, type ProjectEntry } from '@/stores/runs'
import { openSurface } from '@/lib/surfaceOpen'
import { matchProjectFile, parseLineRef } from '@/lib/fileLinks'

export function useRunProjectFiles(deps: { project: Readonly<Ref<Project | undefined>> }) {
  const { project } = deps
  const runsStore = useRunsStore()

  // shallowRef: up to ~50k entries that are only ever replaced wholesale, never
  // mutated — deep-proxying them made every scan in the mention picker slow.
  const projectFiles = shallowRef<ProjectEntry[]>([])
  const projectFilesPath = ref<string | null>(null)

  // A forced refresh (each new @-mention session) still reuses a list walked
  // within this window: re-walking a big repo on every `@` was a visible stall.
  const PROJECT_FILES_TTL_MS = 30_000
  let projectFilesFetchedAt = 0
  let projectFilesInflight: { path: string; promise: Promise<void> } | null = null

  async function ensureProjectFiles(force = false) {
    const path = project.value?.path
    if (!path) return
    // Skip the walk only when the cache is warm AND no refresh was requested.
    // `force` is passed when a new @-mention session starts so newly-added files
    // (e.g. a file just copied into the folder) show up without a reload — unless
    // the list is younger than PROJECT_FILES_TTL_MS.
    const warm = projectFilesPath.value === path && projectFiles.value.length > 0
    if (warm && (!force || Date.now() - projectFilesFetchedAt < PROJECT_FILES_TTL_MS)) return
    if (projectFilesInflight?.path === path) return projectFilesInflight.promise
    const promise = (async () => {
      try {
        const list = await runsStore.listProjectFiles(path)
        if (project.value?.path !== path) return // switched project meanwhile
        // Keep the old array when nothing changed: a new one re-renders every
        // transcript entry (fileMatcher is a StreamLog v-memo dep).
        const prev = projectFiles.value
        const same = projectFilesPath.value === path && prev.length === list.length
          && prev.every((e, i) => e.path === list[i].path && e.is_dir === list[i].is_dir)
        if (!same) projectFiles.value = list
        projectFilesPath.value = path
        projectFilesFetchedAt = Date.now()
      } catch {
        if (project.value?.path === path) projectFiles.value = []
      } finally {
        if (projectFilesInflight?.path === path) projectFilesInflight = null
      }
    })()
    projectFilesInflight = { path, promise }
    return promise
  }

  // ── Opening a file ────────────────────────────────────────────────────────
  // A file opens as a tab, never in a modal over the conversation: full width,
  // or beside the session in the right half while split (lib/tabActions). A file
  // that already has its own OS window is focused there; ⌘/Ctrl-click opens one.

  // Set of known project file paths, for resolving inline-code mentions.
  const projectFileSet = computed(() => new Set(projectFiles.value.map(e => !e.is_dir && e.path).filter(Boolean) as string[]))

  // Resolve a raw inline-code token (e.g. `src/foo.ts` or just `foo.ts`) to a
  // project file path, or null when it doesn't name a real file. A new function
  // per file set: the list loads asynchronously, often after the transcript has
  // rendered, and the changed identity is what makes StreamLog (v-memo dep) and
  // the v-file-links containers re-decorate once it arrives.
  const fileMatcher = computed(() => {
    const set = projectFileSet.value
    return (raw: string): string | null => matchProjectFile(raw, set)
  })

  // Whether the click being handled held ⌘/Ctrl: recorded on the root in the
  // capture phase, so every file link below (transcript, tree, mentions…) opens
  // its own window on ⌘-click, as in the file viewer, without each one passing
  // the event up.
  let modifierClick = false
  function onRootClickCapture(e: MouseEvent) {
    modifierClick = e.metaKey || e.ctrlKey
    // Only for this click's own handlers (a later keyboard open is a plain one).
    if (modifierClick) setTimeout(() => { modifierClick = false }, 0)
  }

  /**
   * Show a file (optionally scrolled to `line`): as a tab — full width, or in
   * the right half while split — or in its own window on ⌘/Ctrl-click.
   */
  function openFile(path: string, line?: number | null) {
    const projectPath = project.value?.path
    if (!projectPath || !path) return
    void openSurface('file', { projectPath, path, line: line ?? undefined }, modifierClick ? { placement: 'window' } : {})
  }

  function onProseClick(e: MouseEvent) {
    const target = e.target as HTMLElement
    const code = target.closest('code.file-link') as HTMLElement | null
    const path = code?.getAttribute('data-file-path')
    if (path) { e.preventDefault(); openFile(path); return }
    // Markdown link: prevent the webview from navigating (relative hrefs blank
    // the SPA). Open project files in the viewer, external URLs in the browser.
    const anchor = target.closest('a') as HTMLAnchorElement | null
    if (anchor) {
      e.preventDefault()
      const href = anchor.getAttribute('href') ?? ''
      if (!href) return
      if (/^(https?:|mailto:)/i.test(href)) { onOpenUrl(href); return }
      const fp = fileMatcher.value(href.replace(/#.*$/, ''))
      if (fp) openFile(fp, parseLineRef(href))
    }
  }

  function onOpenUrl(url: string) {
    openUrl(url).catch(() => { /* opener unavailable */ })
  }

  return {
    projectFiles,
    ensureProjectFiles,
    fileMatcher,
    onRootClickCapture,
    openFile,
    onProseClick,
    onOpenUrl,
  }
}
