<script setup lang="ts">
/**
 * The Worker side panel's frame, props only: a header carrying "n/limit" and
 * one ⋯ for the panel's settings — the worker limit (−/+) and bulk engine /
 * model / account for every worker (`hideBulkSettings`: left out) — over the
 * worker list in the default slot. `preLaunch`: a hint instead of the list.
 * The desktop's WorkerSidePanel and the Remote Control web session pane fill it.
 */
import { useI18n } from 'vue-i18n'
import { Loader2, Minus, MoreHorizontal, Network, Plus, SlidersHorizontal } from 'lucide-vue-next'
import { Button, DropdownItem, DropdownMenu, DropdownSeparator } from '@/components/ui'
import SidePanelHeader from './SidePanelHeader.vue'

defineProps<{
  /** Workers listed (the header's "n"). */
  count: number
  /** Worker limit shown (and stepped) in the ⋯ menu. */
  cap: number
  savingCap?: boolean
  /** A fresh session not launched yet: no worker list, a hint instead. */
  preLaunch?: boolean
  /** No bulk engine / model / account item in the ⋯ menu. */
  hideBulkSettings?: boolean
}>()
const emit = defineEmits<{
  close: []
  stepCap: [delta: number]
  openSettings: []
}>()
const { t } = useI18n()
</script>

<template>
  <SidePanelHeader :icon="Network" :title="t('conductor.workers')" @close="emit('close')">
    <template #count>
      <span
        class="shrink-0 font-mono text-meta tabular-nums text-muted-foreground"
        :title="t('conductor.workerCount', { n: count, max: cap })"
      ><span class="text-foreground/90">{{ count }}</span>/{{ cap }}</span>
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
        <div class="px-2 pb-1 pt-1.5 text-2xs font-semibold uppercase tracking-wider text-muted-foreground">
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
        <template v-if="count && !hideBulkSettings">
          <DropdownSeparator />
          <DropdownItem @click="emit('openSettings')">
            <SlidersHorizontal class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
            {{ t('conductor.workerSettingsMenu') }}
          </DropdownItem>
        </template>
      </DropdownMenu>
    </template>
  </SidePanelHeader>
  <div v-if="preLaunch" class="p-3 text-meta leading-relaxed text-muted-foreground">
    {{ t('conductor.preLaunchHint') }}
  </div>
  <slot v-else />
</template>
