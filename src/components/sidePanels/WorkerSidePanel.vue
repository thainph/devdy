<script setup lang="ts">
/**
 * Worker side panel: the session's workers (ConductorWorkerPanel) under a
 * header carrying "n/limit" and one ⋯ for the panel's settings — the worker
 * limit (−/+, applied live once launched, seeding the launch cap before) and
 * bulk engine / model / account for every worker. Before launch there are no
 * workers yet, so it guides the user to set the limit and send the goal.
 * The header and menu are WorkerSidePanelFrame (shared with the Remote Control
 * web client).
 */
import ConductorWorkerPanel from '@/components/conductor/ConductorWorkerPanel.vue'
import WorkerSidePanelFrame from './WorkerSidePanelFrame.vue'
import type { ConductorWorker } from '@/stores/conductor'

defineProps<{
  workers: ConductorWorker[]
  activeWorkerId?: string | null
  conductorRunId?: string | null
  /** Worker limit shown (and stepped) in the ⋯ menu. */
  cap: number
  savingCap?: boolean
  /** A fresh session not launched yet: no worker list, a hint instead. */
  preLaunch?: boolean
}>()
const emit = defineEmits<{
  close: []
  openSession: [runId: string]
  backToConductor: []
  menu: [runId: string, e: MouseEvent]
  stepCap: [delta: number]
  openSettings: []
}>()
</script>

<template>
  <WorkerSidePanelFrame
    :count="workers.length"
    :cap="cap"
    :saving-cap="savingCap"
    :pre-launch="preLaunch"
    @close="emit('close')"
    @step-cap="emit('stepCap', $event)"
    @open-settings="emit('openSettings')"
  >
    <ConductorWorkerPanel
      :workers="workers"
      :active-worker-id="activeWorkerId"
      :conductor-run-id="conductorRunId"
      @open-session="emit('openSession', $event)"
      @back-to-conductor="emit('backToConductor')"
      @menu="(id, e) => emit('menu', id, e)"
    />
  </WorkerSidePanelFrame>
</template>
