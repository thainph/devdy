<script setup lang="ts">
/**
 * The web session pane's Worker side panel: the desktop's frame (n/limit, ⋯
 * worker limit) over the shared worker rows, fed from the wire. No bulk
 * engine / model / account item: the remote protocol has no action for it.
 * A running worker's right-click offers Stop (`conductor_worker_cancel`) — the
 * one run action of the desktop's worker menu the Host takes for a worker.
 */
import { ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { Square } from 'lucide-vue-next'
import { ContextMenu, DropdownItem } from '@/components/ui'
import ConductorWorkerList from '@/components/conductor/ConductorWorkerList.vue'
import WorkerSidePanelFrame from '@/components/sidePanels/WorkerSidePanelFrame.vue'
import type { ConductorWorkerItem } from '@/lib/conductorWorkerList'

const props = defineProps<{
  items: ConductorWorkerItem[]
  activeWorkerId?: string | null
  conductorRunId?: string | null
  density: string
  cap: number
  savingCap?: boolean
  /** Worker ids with a Stop in flight. */
  stopping?: Readonly<Record<string, true>>
}>()
const emit = defineEmits<{
  close: []
  openSession: [runId: string]
  backToConductor: []
  stepCap: [delta: number]
  stop: [runId: string]
}>()
const { t } = useI18n()

const menu = ref<{ x: number; y: number; id: string } | null>(null)
function onMenu(id: string, e: MouseEvent): void {
  const w = props.items.find((x) => x.id === id)
  menu.value = w?.status === 'running' ? { x: e.clientX, y: e.clientY, id } : null
}
function stop(): void {
  if (menu.value) emit('stop', menu.value.id)
  menu.value = null
}
</script>

<template>
  <WorkerSidePanelFrame
    :count="items.length"
    :cap="cap"
    :saving-cap="savingCap"
    hide-bulk-settings
    @close="emit('close')"
    @step-cap="emit('stepCap', $event)"
  >
    <ConductorWorkerList
      :items="items"
      :active-worker-id="activeWorkerId"
      :conductor-run-id="conductorRunId"
      :density="density"
      @open-session="emit('openSession', $event)"
      @back-to-conductor="emit('backToConductor')"
      @menu="onMenu"
    />
  </WorkerSidePanelFrame>
  <ContextMenu :open="!!menu" :x="menu?.x ?? 0" :y="menu?.y ?? 0" @close="menu = null">
    <DropdownItem :disabled="!!menu && !!stopping?.[menu.id]" @click="stop">
      <Square class="h-3.5 w-3.5" :stroke-width="1.75" />
      {{ menu && stopping?.[menu.id] ? t('controller.conductor.stopping') : t('controller.conductor.stop') }}
    </DropdownItem>
  </ContextMenu>
</template>
