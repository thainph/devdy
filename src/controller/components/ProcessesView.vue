<script setup lang="ts">
/**
 * C5 — Background Processes.
 * Lists Devdy-managed background processes.  Kill action requires explicit
 * in-page confirm before sending `kill_process` to the Host.
 *
 * Backend-agnostic: state comes in as props, actions go out as events.
 */
import { ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { Loader2, RefreshCw, X } from 'lucide-vue-next'
import type { RemoteProcEntry } from '../protocol'
import { Button } from '@/components/ui'
import type { ConnStatus } from '../connection'
import ControllerSheet from './ControllerSheet.vue'

const props = defineProps<{
  status: ConnStatus
  entries: RemoteProcEntry[]
  /** ID of an entry currently being stopped (optimistic). */
  killing: string | null
  /** Last kill error (translated). */
  killError: string | null
}>()

const emit = defineEmits<{
  refresh: []
  kill: [id: string]
  'clear-error': []
}>()

const { t } = useI18n()

/** Entry id whose confirm sheet is open. */
const confirmId = ref<string | null>(null)

function openConfirm(id: string): void {
  confirmId.value = id
}

function closeConfirm(): void {
  confirmId.value = null
}

function confirmKill(): void {
  const id = confirmId.value
  if (!id) return
  confirmId.value = null
  emit('kill', id)
}

function stateLabel(state: string): string {
  const key = `controllerC3C5.processes.state.${state}`
  return t(key, state)
}

function uptimeLabel(secs: number): string {
  if (secs < 60) return '<1m'
  const totalMinutes = Math.floor(secs / 60)
  const hours = Math.floor(totalMinutes / 60)
  const minutes = totalMinutes % 60
  if (hours > 0) return `${hours}h${minutes > 0 ? `${minutes}m` : ''}`
  return `${minutes}m`
}

const loading = ref(props.entries.length === 0 && props.status !== 'connected')
// Once we've received entries or confirmed connected, stop showing the spinner.
// The parent sends `list_processes` on mount; a reply clears entries === 0.
</script>

<template>
  <div class="flex h-full min-h-0 flex-col overflow-auto text-foreground">
    <!-- Header row -->
    <div class="flex items-center justify-between px-3 pt-3 pb-1">
      <h2 class="text-2xs font-medium uppercase tracking-wider text-subtle-foreground">
        {{ t('controllerC3C5.processes.title') }}
      </h2>
      <button
        type="button"
        class="-mr-2 -my-2 flex h-11 items-center gap-1 px-2 text-2xs text-subtle-foreground hover:text-foreground transition-colors cursor-pointer"
        @click="emit('refresh')"
      >
        <RefreshCw class="h-3.5 w-3.5" :stroke-width="2" />
        {{ t('controllerC3C5.processes.refresh') }}
      </button>
    </div>

    <!-- Kill error banner -->
    <div
      v-if="killError"
      class="mx-3 mb-2 flex items-center justify-between gap-2 rounded-lg bg-destructive/10 px-3 py-2 text-sm text-destructive"
    >
      <span>{{ killError }}</span>
      <button
        type="button"
        class="relative shrink-0 cursor-pointer before:absolute before:-inset-3.5"
        :aria-label="t('controller.data.dismiss')"
        @click="emit('clear-error')"
      >
        <X class="h-4 w-4" :stroke-width="2" />
      </button>
    </div>

    <!-- Loading spinner (before first reply) -->
    <div
      v-if="entries.length === 0 && (status === 'reconnecting' || loading)"
      class="flex items-center gap-2 px-3 py-4 text-sm text-subtle-foreground"
    >
      <Loader2 class="h-4 w-4 animate-spin" :stroke-width="2" />
      {{ t('controllerC3C5.processes.loading') }}
    </div>

    <!-- Empty state -->
    <p
      v-else-if="entries.length === 0"
      class="px-3 py-4 text-center text-sm text-subtle-foreground"
    >
      {{ t('controllerC3C5.processes.empty') }}
    </p>

    <!-- Process list -->
    <ul v-else class="flex-1">
      <li
        v-for="entry in entries"
        :key="entry.id"
        class="flex items-center gap-2.5 px-3 py-2.5 border-b border-border/40"
      >
        <div class="min-w-0 flex-1">
          <div class="flex items-center gap-1.5">
            <span class="text-sm font-medium truncate">{{ entry.label }}</span>
            <span
              class="shrink-0 rounded-full px-1.5 py-0.5 text-2xs font-medium"
              :class="
                entry.state === 'active'
                  ? 'bg-success/15 text-success'
                  : 'bg-muted text-subtle-foreground'
              "
            >
              {{ stateLabel(entry.state) }}
            </span>
          </div>
          <div class="text-2xs text-subtle-foreground truncate tabular-nums">
            <span v-if="entry.project_name">{{ entry.project_name }} · </span>
            <span v-if="entry.pid">{{ t('controllerC3C5.processes.pid', { pid: entry.pid }) }} · </span>
            <span>{{ uptimeLabel(entry.uptime_secs) }}</span>
          </div>
        </div>

        <!-- Kill button -->
        <button
          v-if="entry.id !== killing"
          type="button"
          class="-my-1 h-11 shrink-0 rounded-md px-3 text-xs font-medium text-destructive hover:bg-destructive/10 transition-colors cursor-pointer"
          @click="openConfirm(entry.id)"
        >
          {{ t('controllerC3C5.processes.kill') }}
        </button>
        <div v-else class="shrink-0 flex items-center gap-1 text-2xs text-subtle-foreground">
          <Loader2 class="h-3.5 w-3.5 animate-spin" :stroke-width="2" />
          {{ t('controllerC3C5.processes.killing') }}
        </div>
      </li>
    </ul>

    <!-- Confirm kill sheet -->
    <ControllerSheet
      v-if="confirmId !== null"
      role="alertdialog"
      :title="t('controllerC3C5.processes.killConfirm')"
      :closable="false"
      @close="closeConfirm"
    >
      <p class="px-4 pb-3 text-sm text-muted-foreground">{{ t('controllerC3C5.processes.killConfirmBody') }}</p>
      <div class="grid gap-2 px-4 pb-2">
        <Button variant="destructive" class="h-11 w-full" @click="confirmKill">
          {{ t('controllerC3C5.processes.killConfirmAction') }}
        </Button>
        <Button variant="outline" class="h-11 w-full" @click="closeConfirm">
          {{ t('controllerC3C5.processes.killCancel') }}
        </Button>
      </div>
    </ControllerSheet>
  </div>
</template>
