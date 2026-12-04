// The desktop app's platform services (see lib/platform.ts), provided once on
// the app in main.ts.
import type { Router } from 'vue-router'
import { convertFileSrc } from '@tauri-apps/api/core'
import { openPath as tauriOpenPath, openUrl } from '@tauri-apps/plugin-opener'
import type { PlatformServices } from '@/lib/platform'
import { focusSessionWindow } from '@/lib/sessionWindow'
import { useWorkspaceTabsStore } from '@/stores/workspaceTabs'

export function createTauriPlatform(router: Router): PlatformServices {
  return {
    openExternal(url) {
      const opened = openUrl(url)
      opened.catch(() => {
        /* opener unavailable: only a caller that awaits it says so */
      })
      return opened
    },
    resolveFileSrc: (path) => convertFileSrc(path),
    openPath: (path) => tauriOpenPath(path),
    openSession(runId, projectId) {
      // Without its project there is no tab to open: focus its own window, if any.
      if (!projectId) {
        void focusSessionWindow(runId)
        return
      }
      // Open the project's workspace tab before routing (as usePermissionDecisions does).
      useWorkspaceTabsStore().open(projectId, runId)
      router.push({ name: 'project-run-detail', params: { projectId, runId } }).catch(() => {})
    },
    canPopout: true,
    isRemote: false,
  }
}
