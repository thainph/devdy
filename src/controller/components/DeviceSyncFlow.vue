<script setup lang="ts">
/**
 * Device sync from the browser (host feature `device_sync`), shared by the phone's Setting
 * page and the desktop-browser Settings → Devices dialog: pick an online machine whose key the
 * Host remembers, tick what to pull (web categories only), watch the comparison, choose a side
 * per conflict (the desktop's SyncConflictCard), apply, read the report. Project matching,
 * the master password, history / undo and re-logins stay on the desktop app.
 */
import { computed, onMounted } from 'vue'
import { useI18n } from 'vue-i18n'
import { ArrowDownToLine, Check, KeyRound, Loader2, Lock, Monitor, RefreshCw } from 'lucide-vue-next'
import { Banner, Button, Checkbox } from '@/components/ui'
import SyncConflictCard from '@/components/deviceSync/SyncConflictCard.vue'
import {
  PLAN_COLUMNS,
  SYNC_PHASES,
  choiceCounts,
  compactReport,
  deviceLabels,
  groupWarnings,
  planTotals,
  progressPercent,
  reportTotals,
  syncDay,
  type SyncWarning,
} from '@/lib/deviceSync'
import {
  DESKTOP_ONLY_SYNC_CATEGORIES,
  WEB_SYNC_CATEGORIES,
  deviceSelectable,
  remoteSyncErrorKey,
  webCategoryKeys,
} from '@/lib/deviceSyncRemote'
import type { DeviceSyncFlow } from '../deviceSync'

const props = defineProps<{ flow: DeviceSyncFlow }>()

const { t, te } = useI18n()
const s = computed(() => props.flow.state)

onMounted(() => {
  if (s.value.devices === null) props.flow.loadDevices()
})

const labels = computed(() => deviceLabels(s.value.devices ?? []))
const name = computed(() => (s.value.picked ? labels.value[s.value.picked.deviceId] ?? s.value.picked.alias : ''))

const lastLine = computed(() => {
  const last = s.value.last
  if (!last) return null
  const day = syncDay(last.at)
  if (!day) return null
  const d = new Date(last.at)
  const time = d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
  const when = day === 'earlier'
    ? t('deviceSync.last.earlier', { date: d.toLocaleDateString(), time })
    : t(`deviceSync.last.${day}`, { time })
  return t('deviceSync.last.line', { when, name: last.sourceAlias || `Devdy · ${last.sourceDeviceId.slice(0, 8)}` })
})

const errorText = computed(() => (s.value.error ? t(remoteSyncErrorKey(s.value.error), { name: name.value }) : null))
const ticked = computed(() => webCategoryKeys(s.value.categories).length)

const phaseIndex = computed(() => SYNC_PHASES.indexOf(s.value.progress?.phase ?? 'connecting'))
/** Download progress once its size is known, else how far through the steps. */
const barWidth = computed(() => {
  const p = s.value.progress
  if (p?.phase === 'downloading' && p.total > 0) return progressPercent(p)
  return Math.round(((Math.max(0, phaseIndex.value) + 1) / SYNC_PHASES.length) * 100)
})

const planLine = computed(() => {
  if (!s.value.plan) return []
  const totals = planTotals(s.value.plan)
  return PLAN_COLUMNS.filter((c) => c !== 'conflicts' && totals[c] > 0).map((c) => `${totals[c]} ${t(`deviceSync.plan.columns.${c}`)}`)
})
const conflicts = computed(() => s.value.plan?.conflicts ?? [])
const counts = computed(() => choiceCounts(s.value.choices, conflicts.value))
const nothingToDo = computed(() => !!s.value.plan && !planLine.value.length && !conflicts.value.length)

const report = computed(() => s.value.report)
const table = computed(() => (report.value ? compactReport(report.value) : { rows: [], columns: [], hidden: 0 }))
const totals = computed(() => (report.value ? reportTotals(report.value) : null))
const warnings = computed(() => (report.value ? groupWarnings(report.value.warnings) : []))

function sectionLabel(key: string): string {
  const path = `deviceSync.sections.${key}`
  return te(path) ? t(path) : key
}

/** A report line; free-text details stay on the Host (emptied there), shown as a pointer. */
function warningText(w: SyncWarning): string {
  const params: Record<string, string> = { ...w.params }
  for (const k of ['error', 'message', 'detail']) {
    if (k in params && !params[k]) params[k] = t('controller.deviceSync.report.detailOnDesktop')
  }
  if (params.section) params.section = sectionLabel(params.section)
  if (params.kind) {
    const path = `deviceSync.linkKinds.${params.kind}`
    params.kind = te(path) ? t(path) : params.kind
  }
  const path = `deviceSync.warnings.${w.code}`
  return te(path) ? t(path, params) : t('controller.deviceSync.report.detailOnDesktop')
}

const busy = computed(() => s.value.step === 'analyzing' || s.value.step === 'applying')
</script>

<template>
  <div class="space-y-3 text-foreground" data-device-sync :data-step="s.step">
    <p v-if="lastLine" class="text-meta text-muted-foreground" data-device-sync-last>{{ lastLine }}</p>
    <p v-else class="text-meta text-muted-foreground" data-device-sync-last>{{ t('deviceSync.last.never') }}</p>

    <Banner v-if="errorText" tone="destructive" live data-device-sync-error>{{ errorText }}</Banner>

    <!-- 1. Devices -->
    <section v-if="s.step === 'devices'" class="space-y-2">
      <div class="flex items-center gap-2">
        <p class="flex-1 text-xs font-medium">{{ t('controller.deviceSync.devices.title') }}</p>
        <Button variant="ghost" size="xs" :disabled="s.loadingDevices" :aria-label="t('deviceSync.device.refresh')" data-device-sync-refresh @click="flow.loadDevices()">
          <Loader2 v-if="s.loadingDevices" class="h-3 w-3 animate-spin" :stroke-width="2" />
          <RefreshCw v-else class="h-3 w-3" :stroke-width="2" />
        </Button>
      </div>
      <p v-if="s.devicesError" class="text-meta text-destructive">{{ t(remoteSyncErrorKey(s.devicesError), { name: '' }) }}</p>
      <p v-else-if="s.devices === null" class="text-meta text-muted-foreground">{{ t('deviceSync.device.loading') }}</p>
      <p v-else-if="!s.devices.length" class="text-meta text-muted-foreground">{{ t('deviceSync.device.empty') }}</p>
      <ul v-else class="divide-y divide-border/50 rounded-lg border border-border/60">
        <li v-for="d in s.devices" :key="d.deviceId">
          <button
            type="button"
            class="flex w-full items-center gap-3 px-3 py-2.5 text-left disabled:cursor-not-allowed"
            :class="deviceSelectable(d) ? 'cursor-pointer hover:bg-accent/50' : 'opacity-60'"
            :disabled="!deviceSelectable(d)"
            :data-sync-device="d.deviceId"
            @click="flow.pick(d)"
          >
            <Monitor class="h-4 w-4 shrink-0 text-muted-foreground" :stroke-width="1.75" />
            <span class="min-w-0 flex-1">
              <span class="block truncate text-xs font-medium">{{ labels[d.deviceId] }}</span>
              <span class="block text-meta text-muted-foreground">
                {{ d.appVersion ? t('deviceSync.device.version', { version: d.appVersion }) : t('deviceSync.device.versionUnknown') }}
              </span>
              <span v-if="!deviceSelectable(d)" class="mt-0.5 flex items-start gap-1 text-meta text-muted-foreground" data-sync-device-no-key>
                <Lock class="mt-0.5 h-3 w-3 shrink-0" :stroke-width="1.75" />
                {{ t('controller.deviceSync.devices.noKey') }}
              </span>
            </span>
            <KeyRound v-if="deviceSelectable(d)" class="h-3.5 w-3.5 shrink-0 text-success" :stroke-width="2" :aria-label="t('deviceSync.saved.using')" />
          </button>
        </li>
      </ul>
    </section>

    <!-- 2. Categories -->
    <section v-else-if="s.step === 'categories'" class="space-y-2">
      <p class="text-xs">{{ t('controller.deviceSync.categories.from', { name }) }}</p>
      <ul class="space-y-1.5">
        <li v-for="k in WEB_SYNC_CATEGORIES" :key="k">
          <Checkbox :model-value="s.categories[k]" :data-sync-category="k" @update:model-value="flow.setCategory(k, $event)">
            <span class="block text-xs">{{ t(`deviceSync.sections.${k}`) }}</span>
            <span class="block text-meta text-muted-foreground">{{ t(`deviceSync.short.${k}`) }}</span>
          </Checkbox>
        </li>
        <li v-for="k in DESKTOP_ONLY_SYNC_CATEGORIES" :key="k">
          <Checkbox :model-value="false" disabled :data-sync-category="k">
            <span class="block text-xs text-muted-foreground">{{ t(`deviceSync.sections.${k}`) }}</span>
            <span class="block text-meta text-muted-foreground">{{ t('controller.deviceSync.categories.desktopOnly') }}</span>
          </Checkbox>
        </li>
      </ul>
      <p class="text-meta text-muted-foreground">{{ t('controller.deviceSync.categories.desktopOnlyHint') }}</p>
      <div class="flex justify-end gap-2 pt-1">
        <Button variant="outline" size="sm" @click="flow.back()">{{ t('deviceSync.actions.back') }}</Button>
        <Button size="sm" :disabled="!ticked" data-device-sync-analyze @click="flow.analyze()">
          <ArrowDownToLine class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('controller.deviceSync.categories.analyze', { name }) }}
        </Button>
      </div>
    </section>

    <!-- 3 / 5. Running -->
    <section v-else-if="busy" class="space-y-2" data-device-sync-running>
      <p class="flex items-center gap-2 text-xs font-medium">
        <Loader2 class="h-3.5 w-3.5 animate-spin text-primary" :stroke-width="2" />
        {{ s.step === 'applying' ? t('deviceSync.running.applying') : t(`deviceSync.phases.${s.progress?.phase ?? 'connecting'}`, { name }) }}
      </p>
      <div v-if="s.step === 'analyzing'" class="h-1.5 overflow-hidden rounded-full bg-muted">
        <div class="h-full bg-primary transition-[width]" :style="{ width: `${barWidth}%` }" />
      </div>
      <p class="text-meta text-muted-foreground">{{ t('deviceSync.running.keepOpen') }}</p>
    </section>

    <!-- 4. Review -->
    <section v-else-if="s.step === 'review' && s.plan" class="space-y-3" data-device-sync-review>
      <p class="text-xs font-medium">{{ t('deviceSync.plan.title', { name }) }}</p>
      <p v-if="nothingToDo" class="text-meta text-muted-foreground">{{ t('deviceSync.plan.nothing') }}</p>
      <p v-else-if="planLine.length" class="text-meta text-muted-foreground">{{ planLine.join(' · ') }}</p>
      <p v-if="s.plan.notSent.length" class="text-meta text-muted-foreground">
        {{ t('deviceSync.plan.notSent', { name, list: s.plan.notSent.map(sectionLabel).join(', ') }) }}
      </p>
      <Banner v-if="flow.blocked.value" tone="warning" data-device-sync-blocked>
        {{ t('controller.deviceSync.errors.project_match_required') }}
      </Banner>
      <template v-if="conflicts.length">
        <div class="flex flex-wrap items-center gap-2">
          <p class="flex-1 text-xs font-medium">{{ t('deviceSync.conflicts.title', { n: conflicts.length }) }}</p>
          <Button variant="ghost" size="xs" @click="flow.chooseAll('a')">{{ t('deviceSync.conflicts.allThere', { name }) }}</Button>
          <Button variant="ghost" size="xs" @click="flow.chooseAll('b')">{{ t('deviceSync.conflicts.allHere') }}</Button>
        </div>
        <SyncConflictCard
          v-for="c in conflicts"
          :key="c.id"
          :conflict="c"
          :choice="s.choices[c.id] ?? c.suggested"
          :name="name"
          :data-sync-conflict="c.id"
          @choose="flow.choose(c.id, $event)"
        />
      </template>
      <div class="flex flex-wrap justify-end gap-2 pt-1">
        <Button variant="outline" size="sm" data-device-sync-cancel @click="flow.back()">{{ t('deviceSync.actions.cancel') }}</Button>
        <Button size="sm" :disabled="!!flow.blocked.value || nothingToDo" data-device-sync-apply @click="flow.apply()">
          <Check class="h-3.5 w-3.5" :stroke-width="2" />
          {{ conflicts.length ? t('deviceSync.actions.applyChoices', { a: counts.a, b: counts.b, name }) : t('deviceSync.actions.apply') }}
        </Button>
      </div>
    </section>

    <!-- 6. Report -->
    <section v-else-if="s.step === 'report' && report" class="space-y-3" data-device-sync-report>
      <Banner tone="success">{{ t('controller.deviceSync.report.done', { name }) }}</Banner>
      <p v-if="totals" class="text-meta text-muted-foreground">
        {{ (['created', 'updated', 'deleted', 'skipped', 'kept', 'resolvedA', 'resolvedB', 'partial', 'failed'] as const)
          .filter((k) => totals![k] > 0)
          .map((k) => t(`deviceSync.result.total.${k}`, { n: totals![k] }))
          .join(' · ') || t('deviceSync.plan.nothing') }}
      </p>
      <div v-if="table.rows.length" class="overflow-x-auto rounded-lg border border-border/60">
        <table class="w-full text-meta">
          <thead class="text-muted-foreground">
            <tr>
              <th class="px-2 py-1 text-left font-medium" />
              <th v-for="c in table.columns" :key="c" class="px-2 py-1 text-right font-medium">{{ t(`deviceSync.result.${c}`) }}</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="r in table.rows" :key="r.key" class="border-t border-border/50">
              <td class="px-2 py-1">{{ sectionLabel(r.key) }}</td>
              <td v-for="c in table.columns" :key="c" class="px-2 py-1 text-right tabular-nums">{{ r.counts[c] || '' }}</td>
            </tr>
          </tbody>
        </table>
      </div>
      <p v-if="table.hidden" class="text-meta text-muted-foreground">{{ t('deviceSync.result.hidden', { n: table.hidden }) }}</p>
      <div v-for="g in warnings" :key="g.group" class="space-y-1 rounded-md border border-warning/30 bg-warning/10 p-2.5" :data-sync-warnings="g.group">
        <p class="text-meta font-medium">{{ t(`deviceSync.warningGroups.${g.group}`, { n: g.items.length }) }}</p>
        <p v-for="(w, i) in g.items" :key="i" class="break-words text-meta">{{ warningText(w) }}</p>
      </div>
      <p class="text-meta text-muted-foreground">{{ t('controller.deviceSync.report.historyOnDesktop') }}</p>
      <div class="flex justify-end">
        <Button variant="outline" size="sm" data-device-sync-again @click="flow.reset()">{{ t('controller.deviceSync.report.again') }}</Button>
      </div>
    </section>
  </div>
</template>
