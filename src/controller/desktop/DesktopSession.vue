<script setup lang="ts">
/**
 * The paired desktop layout. Mounted only in the session phase so the surface
 * router never touches the URL hash before the session's boot has read a
 * pairing link from it. Provides the router and the web platform services, and
 * registers this layout with the session (where to land / re-open / show).
 */
import { onBeforeUnmount, provide } from 'vue'
import { PLATFORM_KEY } from '@/lib/platform'
import { runIdOf } from '@/lib/remoteDesktop/surfaceHash'
import { useControllerSession } from '../session'
import DesktopShell from './DesktopShell.vue'
import { runPaneComposer, runPaneOutboxStarted, runPanesVisible } from './runPanes'
import { createWebPlatform, guardBrowserLinks } from './platform'
import { createSurfaceRouter, SURFACE_ROUTER_KEY } from './surfaceRouter'

const session = useControllerSession()
const { runStore, conductorStore } = session

/** A run's project: from the run list, else (a worker) from its conductor's row. */
function projectOf(runId: string): string | undefined {
  const list = runStore.state.runList
  const own = list.find((r) => r.id === runId)
  if (own) return own.project_id
  const parent = conductorStore.state.parentOf[runId]
  return parent ? list.find((r) => r.id === parent)?.project_id : undefined
}

const router = createSurfaceRouter(projectOf)
provide(SURFACE_ROUTER_KEY, router)
provide(PLATFORM_KEY, createWebPlatform(router.openSession))
// Links the browser would follow by itself (middle-click, its link menu) keep to
// the schemes openExternal allows.
const offLinkGuard = guardBrowserLinks()

const offLayout = session.setLayout({
  openRunIds: () => {
    const ids = [runIdOf(router.left.value), runIdOf(router.right.value)]
    return ids.filter((id, i): id is string => !!id && ids.indexOf(id) === i)
  },
  showRun: (id) => router.openSession(id),
  showInbox: () => router.openSurface('dashboard'),
  showTodo: (todoId) => router.openSurface('todos', todoId ? { id: todoId } : {}),
  // T2: the run panes on screen answer for their composers.
  composerFor: runPaneComposer,
  onOutboxStarted: runPaneOutboxStarted,
  onVisible: runPanesVisible,
  // A run the Host no longer has: its pane returns to the session list.
  closeRun: (id) => router.forgetRun(id),
})

// Unpairing forgets this browser's tabs: they name the old Host's projects.
const offReset = session.onReset((reason) => {
  if (reason === 'disconnect') router.forgetAll()
})

onBeforeUnmount(() => {
  offLinkGuard()
  offReset()
  offLayout()
  router.dispose()
})
</script>

<template>
  <DesktopShell />
</template>
