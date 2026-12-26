<script setup lang="ts">
// Settings → Engines: the bundled engines' status, install and disk usage
// (replaces Engine Paths; path fields removed per spec §6.3).
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { Cpu, RefreshCw, FolderOpen, Download } from 'lucide-vue-next'
import { Badge, Button, Card } from '@/components/ui'
import { useEnginesStore } from '@/stores/engines'
import { engineDisplayName, formatBytes } from '@/lib/engines'
import type { EngineState } from '@/stores/engines'

function engineBadgeTone(state: EngineState) {
  if (state === 'ok') return 'success' as const
  if (state === 'installing' || state === 'outdated') return 'info' as const
  if (state === 'broken') return 'warning' as const
  if (state === 'error') return 'error' as const
  return 'neutral' as const
}

const { t } = useI18n()
const enginesStore = useEnginesStore()

// Sum of all engines' current (in-use) bytes; used by the storage legend.
const enginesDiskCurrentBytes = computed(() =>
  enginesStore.diskUsage?.engines.reduce((sum, e) => sum + e.currentBytes, 0) ?? 0,
)
</script>

<template>
  <Card body-class="p-4 space-y-4">
    <template #header>
      <Cpu class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('engines.settings.title') }}</span>
    </template>

    <!-- header actions -->
    <div class="flex items-center justify-between gap-2">
      <span />
      <div class="flex gap-2">
        <Button size="xs" variant="outline" :disabled="enginesStore.loading" @click="enginesStore.fetchStatus()">
          <RefreshCw class="h-3 w-3" :class="enginesStore.loading && 'animate-spin'" :stroke-width="2" />
          {{ t('engines.settings.recheck') }}
        </Button>
        <Button size="xs" variant="outline" @click="enginesStore.openDir()">
          <FolderOpen class="h-3 w-3" :stroke-width="2" />
        </Button>
      </div>
    </div>

    <!-- engine table
         Narrow (<32rem panel ≈ <560px window): 3-col, version folds under name.
         Wide (≥32rem panel): 4-col with separate version column. -->
    <div class="rounded-lg border border-border overflow-hidden" role="table">
      <!-- header row -->
      <div
        class="grid gap-3 items-center bg-muted px-3.5 py-1.5
          grid-cols-[minmax(140px,1.3fr)_minmax(110px,1fr)_auto]
          @[32rem]/panel:grid-cols-[minmax(140px,1.3fr)_minmax(90px,.8fr)_minmax(110px,1fr)_auto]"
      >
        <span class="text-2xs font-semibold uppercase tracking-wider text-muted-foreground">{{ t('engines.settings.table.engine') }}</span>
        <span class="hidden text-2xs font-semibold uppercase tracking-wider text-muted-foreground @[32rem]/panel:block">{{ t('engines.settings.table.version') }}</span>
        <span class="text-2xs font-semibold uppercase tracking-wider text-muted-foreground">{{ t('engines.settings.table.status') }}</span>
        <span />
      </div>

      <!-- engine rows -->
      <template v-for="st in enginesStore.statuses" :key="st.engine">
        <div
          class="grid gap-3 items-center border-t border-border bg-card px-3.5 py-2.5
            grid-cols-[minmax(140px,1.3fr)_minmax(110px,1fr)_auto]
            @[32rem]/panel:grid-cols-[minmax(140px,1.3fr)_minmax(90px,.8fr)_minmax(110px,1fr)_auto]"
          role="row"
        >
          <!-- name: version shown as mono sub-line on narrow screens -->
          <div class="min-w-0">
            <div class="font-semibold truncate">{{ engineDisplayName(st.engine) }}</div>
            <div class="text-2xs text-muted-foreground">
              {{ st.engine === 'codex' ? t('engines.settings.optional') : t('engines.settings.required') }}
            </div>
            <div class="font-mono text-2xs text-muted-foreground @[32rem]/panel:hidden">
              <template v-if="st.state === 'outdated' && st.installedVersion">{{ st.installedVersion }} → {{ st.requiredVersion }}</template>
              <template v-else>{{ st.requiredVersion }}</template>
            </div>
          </div>

          <!-- version column (wide screens only) -->
          <span class="hidden font-mono text-xs text-muted-foreground @[32rem]/panel:block">
            <template v-if="st.state === 'outdated' && st.installedVersion">{{ st.installedVersion }} → {{ st.requiredVersion }}</template>
            <template v-else>{{ st.requiredVersion }}</template>
          </span>

          <!-- status: flex column so Badge stays a pill (not stretched by grid) -->
          <div class="flex flex-col gap-1 items-start min-w-0">
            <Badge :tone="engineBadgeTone(st.state)" size="xs">
              {{ t(`engines.state.${st.state}`) }}
            </Badge>
            <div
              v-if="st.state === 'installing' && st.progress"
              class="h-1 w-full overflow-hidden rounded-full bg-muted"
              role="progressbar"
              :aria-valuenow="st.progress.totalBytes ? Math.round(st.progress.downloadedBytes / st.progress.totalBytes * 100) : 0"
              aria-valuemin="0"
              aria-valuemax="100"
            >
              <div
                class="h-full rounded-full bg-info transition-all"
                :style="{ width: st.progress.totalBytes ? `${Math.round(st.progress.downloadedBytes / st.progress.totalBytes * 100)}%` : '50%' }"
              />
            </div>
          </div>

          <!-- actions: flex-wrap so buttons don't overflow the auto column -->
          <div class="flex flex-wrap items-center justify-end gap-1.5">
            <Button
              v-if="st.state === 'installing'"
              size="xs"
              variant="ghost"
              @click="enginesStore.cancelInstall(st.engine)"
            >
              {{ t('engines.settings.actions.cancel') }}
            </Button>
            <Button
              v-else-if="st.state === 'missing'"
              size="xs"
              @click="enginesStore.install(st.engine)"
            >
              <Download class="h-3 w-3" :stroke-width="2" />
              {{ t('engines.settings.actions.install', { size: st.engine === 'codex' ? '~60 MB' : '~75 MB' }) }}
            </Button>
            <template v-else-if="st.state === 'ok' || st.state === 'broken' || st.state === 'error'">
              <Button size="xs" variant="outline" @click="enginesStore.install(st.engine)">
                {{ t('engines.settings.actions.reinstall') }}
              </Button>
              <Button
                v-if="st.engine === 'codex'"
                size="xs"
                variant="ghost"
                class="text-destructive hover:text-destructive"
                @click="enginesStore.uninstall(st.engine)"
              >
                {{ t('engines.settings.actions.uninstall') }}
              </Button>
            </template>
          </div>
        </div>
      </template>
    </div>

    <!-- disk usage: 2-segment bar (Đang dùng / Bản cũ), button at title -->
    <div
      v-if="enginesStore.diskUsage"
      class="rounded-lg border border-border bg-card px-3.5 py-3 space-y-2"
    >
      <!-- title row + clean button -->
      <div class="flex flex-wrap items-center justify-between gap-2">
        <div class="flex flex-wrap items-baseline gap-2">
          <span class="font-semibold text-sm">{{ t('engines.settings.disk.title') }}</span>
          <span class="text-xs text-muted-foreground">
            {{ formatBytes(enginesStore.diskUsage.totalBytes) }}
            {{ t('engines.settings.disk.path', { path: '~/.devdy/engines' }) }}
          </span>
        </div>
        <Button
          v-if="enginesStore.diskUsage.reclaimableBytes > 0"
          size="xs"
          variant="outline"
          @click="enginesStore.gc()"
        >
          {{ t('engines.settings.disk.cleanBtn', { size: formatBytes(enginesStore.diskUsage.reclaimableBytes) }) }}
        </Button>
      </div>
      <!-- segmented bar: "Đang dùng" (all engines, primary) + "Bản cũ" (muted) -->
      <div class="flex h-2 overflow-hidden rounded-full bg-muted">
        <div
          v-if="enginesDiskCurrentBytes > 0"
          class="h-full bg-primary transition-all"
          :style="{ width: `${Math.round(enginesDiskCurrentBytes / enginesStore.diskUsage.totalBytes * 100)}%` }"
        />
        <div
          v-if="enginesStore.diskUsage.reclaimableBytes > 0"
          class="h-full bg-muted-foreground/40 transition-all"
          :style="{ width: `${Math.round(enginesStore.diskUsage.reclaimableBytes / enginesStore.diskUsage.totalBytes * 100)}%` }"
        />
      </div>
      <!-- legend: 2 items matching bar colors -->
      <div class="flex flex-wrap gap-3 text-xs text-muted-foreground">
        <span v-if="enginesDiskCurrentBytes > 0" class="flex items-center gap-1.5">
          <span class="inline-block h-2 w-2 rounded-sm bg-primary" />
          {{ t('engines.settings.disk.legend.current', { size: formatBytes(enginesDiskCurrentBytes) }) }}
        </span>
        <span v-if="enginesStore.diskUsage.reclaimableBytes > 0" class="flex items-center gap-1.5">
          <span class="inline-block h-2 w-2 rounded-sm bg-muted-foreground/40" />
          {{ t('engines.settings.disk.legend.old', { size: formatBytes(enginesStore.diskUsage.reclaimableBytes) }) }}
        </span>
      </div>
      <p class="text-xs text-muted-foreground">{{ t('engines.settings.disk.gcNote') }}</p>
    </div>

    <p class="text-xs text-muted-foreground">{{ t('engines.settings.note') }}</p>
  </Card>
</template>
