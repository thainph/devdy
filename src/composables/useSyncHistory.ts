// Device sync undo history (`device_sync_history` / `device_sync_undo`), shared by the
// Sync dialog result and Settings → Devices. An undo asks first, then refreshes every
// synced list; `historyTick` lets every open list reload after a sync or an undo.
import { ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { invoke } from '@/lib/tauri'
import { defaultCategories, syncDay, type SyncHistoryEntry, type UndoReport } from '@/lib/deviceSync'
import { useConfirm } from '@/composables/useConfirm'
import { useDeviceSyncRefresh } from '@/composables/useDeviceSyncRefresh'

const historyTick = ref(0)

/** Tell open history lists that a sync was applied or undone. */
export function bumpSyncHistory() {
  historyTick.value++
}

export function useSyncHistory() {
  const { t } = useI18n()
  const { confirm } = useConfirm()
  const { refreshAfterSync } = useDeviceSyncRefresh()
  const entries = ref<SyncHistoryEntry[]>([])
  const loaded = ref(false)

  async function load() {
    try {
      entries.value = await invoke<SyncHistoryEntry[]>('device_sync_history')
    } catch {
      entries.value = []
    } finally {
      loaded.value = true
    }
  }
  watch(historyTick, () => void load())

  /** "today 14:32" / "yesterday 14:32" / a date, as the last-sync line says it. */
  function when(at: string) {
    const d = new Date(at)
    const day = syncDay(at)
    if (!day) return at
    const time = d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
    return day === 'earlier'
      ? t('deviceSync.last.earlier', { date: d.toLocaleDateString(), time })
      : t(`deviceSync.last.${day}`, { time })
  }

  function sourceName(e: Pick<SyncHistoryEntry, 'sourceAlias' | 'sourceDeviceId'>) {
    return e.sourceAlias || `Devdy · ${e.sourceDeviceId.slice(0, 8)}`
  }

  /** Undo sync `id` after a confirm; `null` when the user said no. Throws the backend error. */
  async function undo(id: string, name: string): Promise<UndoReport | null> {
    const ok = await confirm({
      title: t('deviceSync.history.confirmTitle'),
      message: t('deviceSync.history.confirmMessage', { name }),
      confirmLabel: t('deviceSync.history.confirm'),
      cancelLabel: t('deviceSync.actions.cancel'),
      variant: 'destructive',
    })
    if (!ok) return null
    try {
      return await invoke<UndoReport>('device_sync_undo', { historyId: id })
    } finally {
      bumpSyncHistory()
      await refreshAfterSync(defaultCategories()).catch(() => {})
    }
  }

  return { entries, loaded, load, undo, when, sourceName }
}
