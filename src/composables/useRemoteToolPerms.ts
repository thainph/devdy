// Remote Control asks the main window for a project's standing tool permissions
// (they live in this window's storage, see stores/toolPermissions): read them,
// or apply the project settings page's Allow / Deny / Revoke / Reset all, sync
// the live sessions, and answer with the resulting lists
// (src-tauri/src/remote/tool_perms.rs).
import { onBeforeUnmount, onMounted } from 'vue'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow'
import { invoke } from '@/lib/tauri'
import { useLiveRunsStore } from '@/stores/liveRuns'
import { useToolPermissionsStore } from '@/stores/toolPermissions'

interface ToolPermsRequest {
  request_id: string
  project_id: string
  op: 'get' | 'allow' | 'deny' | 'reset' | 'reset_all'
  tool?: string
}

export function useRemoteToolPerms(): void {
  let unlisten: UnlistenFn | null = null

  onMounted(async () => {
    // Only the main window answers (every window shares the storage).
    if (getCurrentWebviewWindow().label !== 'main') return
    const perms = useToolPermissionsStore()
    const live = useLiveRunsStore()
    unlisten = await listen<ToolPermsRequest>('remote:tool_perms_request', ({ payload }) => {
      const { project_id: projectId, op, tool } = payload
      if (op === 'allow' && tool) perms.allow(projectId, tool)
      else if (op === 'deny' && tool) perms.deny(projectId, tool)
      else if (op === 'reset' && tool) perms.reset(projectId, tool)
      else if (op === 'reset_all') {
        for (const t of [...perms.getAllow(projectId), ...perms.getDeny(projectId)]) perms.reset(projectId, t)
      }
      if (op !== 'get') live.syncToolPermissions(projectId)
      void invoke('remote_tool_perms_reply', {
        requestId: payload.request_id,
        allow: perms.getAllow(projectId),
        deny: perms.getDeny(projectId),
      }).catch(() => { /* the Host gave up waiting */ })
    })
  })

  onBeforeUnmount(() => {
    unlisten?.()
    unlisten = null
  })
}
