// claude.ai connectors: the app-wide list, each project's overrides, and which
// ones a run can't use. Started once per window (App.vue): the run warnings must
// be kept for runs that are not on screen.
import { defineStore } from 'pinia'
import { listen } from '@tauri-apps/api/event'
import { invoke } from '@/lib/tauri'
import { ref } from 'vue'
import { createSyncedResource, type SyncedResource } from '@/lib/syncedResource'
import {
  withAccess,
  withAllAccess,
  withOverride,
  withRunWarning,
  type ClaudeConnectorList,
  type ConnectorAccess,
  type ConnectorErrorCode,
  type ConnectorsUnavailable,
  type ProjectConnector,
  type RunConnectorWarning,
} from '@/lib/claudeConnectors'

export const useClaudeConnectorsStore = defineStore('claudeConnectors', () => {
  const list = ref<ClaudeConnectorList | null>(null)
  const loading = ref(false)
  const refreshing = ref(false)
  /** Why the list could not be read or refreshed; cleared by the next success. */
  const error = ref<ConnectorErrorCode | null>(null)
  const byProject = ref<Record<string, ProjectConnector[]>>({})
  const projectErrors = ref<Record<string, ConnectorErrorCode | null>>({})
  const runWarnings = ref<Record<string, RunConnectorWarning>>({})

  const main = createSyncedResource<ClaudeConnectorList>(
    () => invoke('list_claude_connectors'),
    (v) => { list.value = v },
  )
  const projects = new Map<string, SyncedResource<ProjectConnector[]>>()

  let reads = 0
  /** Some screen asked for the list: keep it current from then on. */
  let wanted = false
  async function fetchConnectors() {
    wanted = true
    reads++
    loading.value = true
    try {
      await main.load()
      error.value = null
    } catch {
      error.value = 'list_failed'
    } finally {
      loading.value = --reads > 0
    }
  }

  /** Asks every account (slow). The outcome is in `error`. */
  async function refresh() {
    if (refreshing.value) return
    refreshing.value = true
    try {
      // Read again instead of using the answer: a level may have changed since.
      await invoke('refresh_claude_connectors')
      await main.load()
      error.value = null
    } catch {
      error.value = 'connector_refresh_failed'
    } finally {
      refreshing.value = false
    }
  }

  async function setAccess(id: string, access: ConnectorAccess) {
    await main.write((v) => withAccess(v, id, access), () => invoke('set_claude_connector_access', { id, access }))
    reloadProjects()
  }

  async function setAll(access: ConnectorAccess) {
    await main.write((v) => withAllAccess(v, access), () => invoke('set_all_claude_connectors_access', { access }))
    reloadProjects()
  }

  function project(projectId: string): SyncedResource<ProjectConnector[]> {
    let p = projects.get(projectId)
    if (!p) {
      p = createSyncedResource<ProjectConnector[]>(
        () => invoke('list_project_claude_connectors', { projectId }),
        (v) => { byProject.value = { ...byProject.value, [projectId]: v } },
      )
      projects.set(projectId, p)
    }
    return p
  }

  async function fetchProject(projectId: string) {
    let failed: ConnectorErrorCode | null = null
    try {
      await project(projectId).load()
    } catch {
      failed = 'list_failed'
    }
    projectErrors.value = { ...projectErrors.value, [projectId]: failed }
  }

  /** `null` = follow the default again. */
  async function setProjectAccess(projectId: string, id: string, access: ConnectorAccess | null) {
    await project(projectId).write(
      (v) => withOverride(v, id, access),
      () => invoke('set_project_claude_connector', { projectId, id, access }),
    )
  }

  /** Their rows carry the defaults and the account status. */
  function reloadProjects() {
    for (const id of projects.keys()) void fetchProject(id)
  }

  function hideRunWarning(runId: string) {
    const w = runWarnings.value[runId]
    if (w) runWarnings.value = { ...runWarnings.value, [runId]: { ...w, hidden: true } }
  }

  let started = false
  async function start() {
    if (started) return
    started = true
    await Promise.all([
      listen<ConnectorsUnavailable>('claude_connectors_unavailable', (e) => {
        runWarnings.value = withRunWarning(runWarnings.value, e.payload)
      }),
      listen('claude_connectors_changed', () => {
        if (wanted) void fetchConnectors()
        reloadProjects()
      }),
    ])
  }

  return {
    list,
    loading,
    refreshing,
    error,
    byProject,
    projectErrors,
    runWarnings,
    fetchConnectors,
    refresh,
    setAccess,
    setAll,
    fetchProject,
    setProjectAccess,
    hideRunWarning,
    start,
  }
})
