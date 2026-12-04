<script setup lang="ts">
/**
 * The web session pane's Worker side panel: the desktop's frame (n/limit, ⋯
 * worker limit) over the shared worker rows, fed from the wire. No bulk
 * engine / model / account item: the remote protocol has no action for it.
 * A worker's right-click opens the shared session menu (`menu`, the desktop's
 * worker menu: the same items as its History row) when the Host takes run
 * actions (`sharedMenu`); an older Host's only one is Stop on a running worker
 * (`conductor_worker_cancel`).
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
  /** Right-click opens the parent's session menu (`menu`) instead of Stop. */
  sharedMenu?: boolean
}>()
const emit = defineEmits<{
  close: []
  openSession: [runId: string]
  backToConductor: []
  stepCap: [delta: number]
  stop: [runId: string]
  menu: [runId: string, e: MouseEvent]
}>()
const { t } = useI18n()

const menu = ref<{ x: number; y: number; id: string } | null>(null)
function onMenu(id: string, e: MouseEvent): void {
  if (props.sharedMenu) {
    emit('menu', id, e)
    return
  }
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
