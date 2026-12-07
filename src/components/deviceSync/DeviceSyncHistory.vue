<script setup lang="ts">
// Settings → Devices: the recent syncs pulled into this machine (3 days / 5 syncs),
// each with "Undo this sync".
import { onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { History, Loader2, Undo2 } from 'lucide-vue-next'
import { Badge, Banner, Button } from '@/components/ui'
import { canUndo, syncErrorCode, type SyncHistoryEntry, type SyncWarning, type UndoReport } from '@/lib/deviceSync'
import { useSyncHistory } from '@/composables/useSyncHistory'

const { t, te } = useI18n()
const { entries, loaded, load, undo, when, sourceName } = useSyncHistory()

const busy = ref<string | null>(null)
const result = ref<UndoReport | null>(null)
const error = ref('')

/** Localised text of an undo report line. */
function warningText(w: SyncWarning) {
  const params: Record<string, string> = { ...w.params }
  if (params.section && te(`deviceSync.sections.${params.section}`)) params.section = t(`deviceSync.sections.${params.section}`)
  const path = `deviceSync.warnings.${w.code}`
  return te(path) ? t(path, params) : (params.message ?? w.code)
}

async function runUndo(e: SyncHistoryEntry) {
  busy.value = e.id
  error.value = ''
  result.value = null
  try {
    const r = await undo(e.id, sourceName(e))
    if (r) result.value = r
  } catch (err) {
    const code = syncErrorCode(err)
    error.value = code ? t(`deviceSync.errors.${code}`, { name: sourceName(e) }) : String(err)
  } finally {
    busy.value = null
  }
}

onMounted(load)
</script>

<template>
  <section class="space-y-2 border-t border-border/50 px-4 py-3">
    <div class="flex items-center gap-1.5">
      <History class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.75" />
      <h4 class="flex-1 text-xs font-medium">{{ t('deviceSync.history.title') }}</h4>
      <span class="text-meta text-subtle-foreground">{{ t('deviceSync.history.help') }}</span>
    </div>
    <Banner v-if="error" tone="destructive" live>{{ error }}</Banner>
    <Banner v-if="result" tone="success" live>
      <span class="block">{{ t('deviceSync.undo.done', { restored: result.restored, removed: result.removed }) }}</span>
      <span v-if="result.skipped" class="block">{{ t('deviceSync.undo.skipped', { n: result.skipped }) }}</span>
      <span v-if="result.partial" class="block">{{ t('deviceSync.undo.partial', { n: result.partial }) }}</span>
      <span v-for="(w, i) in result.warnings" :key="i" class="block text-meta">{{ warningText(w) }}</span>
    </Banner>
    <p v-if="loaded && !entries.length" class="text-meta text-muted-foreground">{{ t('deviceSync.history.empty') }}</p>
    <ul v-else class="divide-y divide-border/50">
      <li v-for="e in entries" :key="e.id" class="flex items-center gap-3 py-1.5">
        <div class="min-w-0 flex-1">
          <p class="truncate text-xs">{{ t('deviceSync.history.entry', { when: when(e.at), name: sourceName(e) }) }}</p>
          <p class="text-meta text-muted-foreground">
            {{ t('deviceSync.history.summary', {
              created: e.summary.created,
              updated: e.summary.updated + e.summary.resolvedA,
              deleted: e.summary.deleted,
            }) }}
          </p>
          <p v-if="e.attention" class="text-meta text-warning">{{ t('deviceSync.history.attention', { n: e.attention }) }}</p>
        </div>
        <Badge v-if="e.undoneAt" size="xs">{{ t('deviceSync.history.undone') }}</Badge>
        <Button
          v-else
          variant="outline"
          size="xs"
          :disabled="!canUndo(e) || busy !== null"
          @click="runUndo(e)"
        >
          <Loader2 v-if="busy === e.id" class="h-3 w-3 animate-spin" :stroke-width="2" />
          <Undo2 v-else class="h-3 w-3" :stroke-width="2" />
          {{ t('deviceSync.actions.undo') }}
        </Button>
      </li>
    </ul>
  </section>
</template>
