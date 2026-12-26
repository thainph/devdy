// The composer's inputs from outside the view: a file menu anywhere (including
// another webview) asking for an @mention, and files dropped from the OS.
import { onUnmounted, type Ref } from 'vue'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import type { Project } from '@/stores/projects'
import { nativeDropPoint, treeDropTargetAt } from '@/lib/fileTreeDnd'
import { FILE_MENTION_EVENT } from '@/lib/fileEvents'

export function useRunComposerListeners(deps: {
  project: Readonly<Ref<Project | undefined>>
  composerVisible: Readonly<Ref<boolean>>
  isDraggingFile: Ref<boolean>
  addDroppedPaths: (paths: string[]) => Promise<void>
  mentionFileInComposer: (path: string) => void
}) {
  const { project, composerVisible, isDraggingFile, addDroppedPaths, mentionFileInComposer } = deps
  let dragDropUnlisten: UnlistenFn | null = null

  // A file menu anywhere (including another webview) asking for an @mention here.
  let mentionUnlisten: UnlistenFn | null = null
  async function setupMentionBridge(disposed: () => boolean) {
    try {
      const unlisten = await listen<{ projectPath: string; path: string }>(
        FILE_MENTION_EVENT,
        (e) => {
          const payload = e.payload
          // Ignore files from a project this screen isn't showing.
          if (!payload?.path || (payload.projectPath && payload.projectPath !== project.value?.path)) return
          mentionFileInComposer(payload.path)
        },
      )
      if (disposed()) unlisten()
      else mentionUnlisten = unlisten
    } catch {
      /* running outside the Tauri shell */
    }
  }

  // Called from the view's onMounted; false when the view was unmounted
  // meanwhile (`disposed()`), and the listener is let go again.
  async function listenFileDrops(disposed: () => boolean): Promise<boolean> {
    // Drag-and-drop files into the composer. Tauri intercepts OS file drops at the
    // native layer (dragDropEnabled defaults on), so the webview's HTML5 `drop`
    // carries no paths — we must use the native event, which gives absolute paths.
    // Drops landing on the file explorer belong to it (copied into the folder
    // under the cursor), so the composer ignores those positions.
    const unlistenDragDrop = await getCurrentWebview().onDragDropEvent((event) => {
      if (!composerVisible.value) return
      const p = event.payload
      const overTree = p.type !== 'leave' && (() => {
        const { x, y } = nativeDropPoint(p.position)
        return treeDropTargetAt(x, y) !== null
      })()
      if (p.type === 'enter' || p.type === 'over') {
        isDraggingFile.value = !overTree
      } else if (p.type === 'leave') {
        isDraggingFile.value = false
      } else if (p.type === 'drop') {
        isDraggingFile.value = false
        if (!overTree) void addDroppedPaths(p.paths)
      }
    })
    if (disposed()) {
      unlistenDragDrop()
      return false
    }
    dragDropUnlisten = unlistenDragDrop
    return true
  }

  onUnmounted(() => {
    dragDropUnlisten?.()
    dragDropUnlisten = null
    mentionUnlisten?.()
    mentionUnlisten = null
  })

  return { setupMentionBridge, listenFileDrops }
}
