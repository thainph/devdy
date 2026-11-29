<script setup lang="ts">
/**
 * Worker side panel: the session's workers (ConductorWorkerPanel) under a
 * header carrying "n/limit" and one ⋯ for the panel's settings — the worker
 * limit (−/+, applied live once launched, seeding the launch cap before) and
 * bulk engine / model / account for every worker. Before launch there are no
 * workers yet, so it guides the user to set the limit and send the goal.
 */
import { useI18n } from 'vue-i18n'
import { Loader2, Minus, MoreHorizontal, Network, Plus, SlidersHorizontal } from 'lucide-vue-next'
import { Button, DropdownItem, DropdownMenu, DropdownSeparator } from '@/components/ui'
import ConductorWorkerPanel from '@/components/conductor/ConductorWorkerPanel.vue'
import SidePanelHeader from './SidePanelHeader.vue'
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
const { t } = useI18n()
</script>

<template>
  <SidePanelHeader :icon="Network" :title="t('conductor.workers')" @close="emit('close')">
    <template #count>
      <span
        class="shrink-0 font-mono text-[11px] tabular-nums text-muted-foreground"
        :title="t('conductor.workerCount', { n: workers.length, max: cap })"
      ><span class="text-foreground/90">{{ workers.length }}</span>/{{ cap }}</span>
    </template>
    <template #actions>
      <DropdownMenu align="right" class="shrink-0">
        <template #trigger="{ open }">
          <Button
            variant="ghost"
            size="icon-xs"
            :class="open && 'bg-accent text-foreground'"
            :title="t('conductor.settings')"
            :aria-label="t('conductor.settings')"
            :aria-expanded="open"
            aria-haspopup="menu"
          >
            <component
              :is="savingCap ? Loader2 : MoreHorizontal"
              class="h-3.5 w-3.5"
              :class="{ 'animate-spin': savingCap }"
              :stroke-width="1.75"
            />
          </Button>
        </template>
        <div class="px-2 pb-1 pt-1.5 text-[10px] font-semibold uppercase tracking-wider text-muted-foreground">
          {{ t('conductor.maxWorkersLabel') }}
        </div>
        <div class="flex items-center gap-2 px-2 pb-1.5" :title="t('conductor.editMaxWorkers')" @click.stop>
          <span class="min-w-0 flex-1 text-xs text-muted-foreground">{{ t('conductor.maxWorkersHint') }}</span>
          <Button
            variant="outline"
            size="icon-xs"
            :disabled="cap <= 1"
            :aria-label="t('conductor.fewerWorkers')"
            @click="emit('stepCap', -1)"
          >
            <Minus class="h-3 w-3" :stroke-width="2" />
          </Button>
          <span class="w-6 text-center font-mono text-xs tabular-nums">{{ cap }}</span>
          <Button
            variant="outline"
            size="icon-xs"
            :disabled="cap >= 100"
            :aria-label="t('conductor.moreWorkers')"
            @click="emit('stepCap', 1)"
          >
            <Plus class="h-3 w-3" :stroke-width="2" />
          </Button>
        </div>
        <template v-if="workers.length">
          <DropdownSeparator />
          <DropdownItem @click="emit('openSettings')">
            <SlidersHorizontal class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
            {{ t('conductor.workerSettingsMenu') }}
          </DropdownItem>
        </template>
      </DropdownMenu>
    </template>
  </SidePanelHeader>
  <div v-if="preLaunch" class="p-3 text-[11px] leading-relaxed text-muted-foreground">
    {{ t('conductor.preLaunchHint') }}
  </div>
  <ConductorWorkerPanel
    v-else
    :workers="workers"
    :active-worker-id="activeWorkerId"
    :conductor-run-id="conductorRunId"
    @open-session="emit('openSession', $event)"
    @back-to-conductor="emit('backToConductor')"
    @menu="(id, e) => emit('menu', id, e)"
  />
</template>
