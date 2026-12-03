<script setup lang="ts">
/**
 * Bottom sheet listing a conductor's workers (replaces the always-open strip):
 * tap a row to open that worker's session; running workers offer Stop, ones
 * waiting for approval offer Open; the max-workers stepper sits below. Every
 * control is a 44px target.
 */
import { useI18n } from 'vue-i18n'
import { ChevronRight, Minus, Plus, Square } from 'lucide-vue-next'
import { Button } from '@/components/ui'
import { modelPill, workerLabel, MAX_MAX_WORKERS, MIN_MAX_WORKERS } from '@/lib/remoteConductor'
import type { ConductorWorkers } from '../composables/useConductorWorkers'

const props = defineProps<{ workers: ConductorWorkers }>()
const emit = defineEmits<{ close: [] }>()
const { t } = useI18n()

function statusLabel(status: string): string {
  const key = `controller.conductor.status.${status}`
  return t(key) === key ? status : t(key)
}
function dotClass(status: string, awaiting: boolean): string {
  if (awaiting) return 'bg-warning'
  if (status === 'running') return 'bg-success animate-pulse'
  if (status === 'failed') return 'bg-destructive'
  return 'bg-subtle-foreground/60'
}
function openWorker(id: string): void {
  emit('close')
  props.workers.open(id)
}
</script>

<template>
  <div class="absolute inset-0 z-20 flex flex-col justify-end">
    <button
      type="button"
      class="absolute inset-0 bg-black/50 cursor-default"
      tabindex="-1"
      :aria-label="t('controllerSession.workers.close')"
      @click="emit('close')"
    />
    <div
      class="relative flex max-h-[75%] flex-col rounded-t-2xl border-t border-border bg-card pt-2.5 pb-[max(1rem,env(safe-area-inset-bottom))] shadow-2xl"
      role="dialog"
      :aria-label="t('controller.conductor.workers')"
    >
      <div class="mx-auto mb-2 h-1.5 w-10 shrink-0 rounded-full bg-foreground/20" />
      <div class="flex shrink-0 items-baseline gap-2 px-4 pb-2">
        <h2 class="text-sm font-semibold text-foreground">{{ t('controller.conductor.workers') }}</h2>
        <span class="text-meta text-muted-foreground">
          {{
            workers.maxWorkers.value !== null
              ? t('controller.conductor.summary', { running: workers.summary.value.running, max: workers.maxWorkers.value })
              : t('controller.conductor.summaryNoCap', { running: workers.summary.value.running })
          }}
        </span>
      </div>

      <ul class="min-h-0 overflow-y-auto overscroll-contain border-t border-border/60">
        <li
          v-for="w in workers.rows.value"
          :key="w.id"
          class="flex min-h-14 items-center gap-2 border-b border-border/40 pr-3 last:border-b-0"
        >
          <button
            type="button"
            class="flex min-h-14 min-w-0 flex-1 items-center gap-3 pl-4 text-left active:bg-muted/60 cursor-pointer"
            :title="t('controller.conductor.open')"
            @click="openWorker(w.id)"
          >
            <span class="h-2 w-2 shrink-0 rounded-full" :class="dotClass(w.status, w.awaiting)" />
            <span class="min-w-0 flex-1">
              <span class="block truncate text-sm text-foreground">{{ workerLabel(w) }}</span>
              <span class="block truncate text-meta" :class="w.awaiting ? 'text-warning' : 'text-muted-foreground'">
                {{ w.awaiting ? t('controller.conductor.awaiting') : statusLabel(w.status) }} · {{ modelPill(w) }}
              </span>
            </span>
          </button>
          <Button
            v-if="w.awaiting"
            variant="primary"
            class="h-11 shrink-0 px-4 text-sm"
            @click="openWorker(w.id)"
          >
            {{ t('controller.conductor.open') }}
          </Button>
          <Button
            v-else-if="w.status === 'running'"
            variant="destructive"
            class="h-11 shrink-0 px-3 text-sm"
            :disabled="workers.isBusy(w.id)"
            :aria-label="t('controller.conductor.stop')"
            @click="workers.stop(w.id)"
          >
            <Square class="h-3 w-3" :stroke-width="2" fill="currentColor" />
            {{ workers.isBusy(w.id) ? t('controller.conductor.stopping') : t('controllerSession.workers.stop') }}
          </Button>
          <ChevronRight v-else class="h-4 w-4 shrink-0 text-muted-foreground" :stroke-width="2" />
        </li>
      </ul>

      <div
        v-if="workers.maxWorkers.value !== null"
        class="flex shrink-0 items-center gap-2 border-t border-border/60 px-4 pt-2"
      >
        <span class="flex-1 text-sm text-foreground">{{ t('controller.conductor.maxWorkers') }}</span>
        <Button
          variant="outline"
          class="h-11 w-11 shrink-0 p-0"
          :aria-label="t('controller.conductor.fewer')"
          :disabled="workers.maxBusy.value || workers.maxWorkers.value <= MIN_MAX_WORKERS"
          @click="workers.stepMax(-1)"
        >
          <Minus class="h-4 w-4" :stroke-width="2" />
        </Button>
        <b class="w-7 text-center text-sm font-semibold tabular-nums">{{ workers.maxWorkers.value }}</b>
        <Button
          variant="outline"
          class="h-11 w-11 shrink-0 p-0"
          :aria-label="t('controller.conductor.more')"
          :disabled="workers.maxBusy.value || workers.maxWorkers.value >= MAX_MAX_WORKERS"
          @click="workers.stepMax(1)"
        >
          <Plus class="h-4 w-4" :stroke-width="2" />
        </Button>
      </div>

      <p v-if="workers.error.value" class="shrink-0 px-4 pt-2 text-meta text-destructive">
        {{ t('controller.conductor.actionFailed', { reason: workers.error.value }) }}
      </p>
    </div>
  </div>
</template>
