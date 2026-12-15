import { defineStore } from 'pinia'
import { invoke } from '@/lib/tauri'
import { ref } from 'vue'
import type {
  ClaudeConnector,
  ClaudeConnectorList,
  ConnectorAccess,
  ProjectConnector,
} from '@/lib/claudeConnectors'

export const useClaudeConnectorsStore = defineStore('claudeConnectors', () => {
  const list = ref<ClaudeConnectorList | null>(null)
  const loading = ref(false)
  const error = ref<string | null>(null)
  const refreshing = ref(false)

  // Per-connector generation counter: prevents an older in-flight request from
  // overwriting a newer optimistic update when the user clicks rapidly.
  const accessGens = new Map<string, number>()

  async function fetchConnectors() {
    loading.value = true
    error.value = null
    try {
      list.value = await invoke<ClaudeConnectorList>('list_claude_connectors')
    } catch (e) {
      error.value = String(e)
    } finally {
      loading.value = false
    }
  }

  async function refresh() {
    refreshing.value = true
    try {
      list.value = await invoke<ClaudeConnectorList>('refresh_claude_connectors')
    } finally {
      refreshing.value = false
    }
  }

  function patchConnector(id: string, access: ConnectorAccess) {
    if (!list.value) return
    list.value = {
      ...list.value,
      connectors: list.value.connectors.map((c: ClaudeConnector) =>
        c.id === id ? { ...c, access } : c,
      ),
    }
  }

  async function setAccess(id: string, access: ConnectorAccess) {
    const prev = list.value?.connectors.find((c) => c.id === id)?.access
    patchConnector(id, access)
    const gen = (accessGens.get(id) ?? 0) + 1
    accessGens.set(id, gen)
    try {
      await invoke('set_claude_connector_access', { id, access })
    } catch (e) {
      if (accessGens.get(id) === gen && prev !== undefined) {
        patchConnector(id, prev)
      }
      throw e
    }
  }

  async function setAll(access: ConnectorAccess) {
    const prevs = new Map((list.value?.connectors ?? []).map((c) => [c.id, c.access]))
    if (list.value) {
      list.value = {
        ...list.value,
        // 'off' applies to every connector; other levels only to connected ones
        connectors: list.value.connectors.map((c: ClaudeConnector) =>
          access === 'off' || c.accounts.some((a) => a.status === 'connected') ? { ...c, access } : c,
        ),
      }
    }
    try {
      await invoke('set_all_claude_connectors_access', { access })
    } catch (e) {
      if (list.value) {
        list.value = {
          ...list.value,
          connectors: list.value.connectors.map((c: ClaudeConnector) => ({
            ...c,
            access: prevs.get(c.id) ?? c.access,
          })),
        }
      }
      throw e
    }
  }

  async function listForProject(projectId: string): Promise<ProjectConnector[]> {
    return await invoke<ProjectConnector[]>('list_project_claude_connectors', { projectId })
  }

  async function setProjectConnector(
    projectId: string,
    id: string,
    access: ConnectorAccess | null,
  ) {
    await invoke('set_project_claude_connector', { projectId, id, access })
  }

  return {
    list,
    loading,
    error,
    refreshing,
    fetchConnectors,
    refresh,
    setAccess,
    setAll,
    listForProject,
    setProjectConnector,
  }
})
