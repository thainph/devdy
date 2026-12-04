/**
 * RadarSource implementation for the web desktop layout (T6).
 * Backed by the controller session's onFrame('radar', …) and radarListCmd().
 */
import { computed, onBeforeUnmount, ref } from 'vue'
import { DEFAULT_THRESHOLDS } from '@/lib/deliveryRadar'
import { parseDoneRules, parsePhoneThresholds } from '@/lib/radarPhone'
import type { RadarSource } from '@/lib/ports/index'
import {
  FEATURE_RADAR,
  hostHas,
  radarListCmd,
  type RadarSnapshotWire,
} from '../../protocol'
import { useControllerSession } from '../../session'

export function createRadarSource(): RadarSource {
  const session = useControllerSession()
  const { send, onFrame, hostFeatures } = session

  const snapshots = ref<readonly RadarSnapshotWire[]>([])
  const doneRulesRaw = ref<unknown>(null)
  const thresholdsRaw = ref<unknown>(null)
  const loading = ref(false)

  const projectNames = computed<Record<string, string>>(() => {
    const out: Record<string, string> = {}
    for (const p of session.runStore.state.projectList) {
      out[p.id] = p.name
    }
    return out
  })

  const doneRules = computed(() => parseDoneRules(doneRulesRaw.value))
  const thresholds = computed(() => parsePhoneThresholds(thresholdsRaw.value))

  const updatedAt = computed<number | null>(() => {
    if (!snapshots.value.length) return null
    return Math.min(...snapshots.value.map((s) => s.savedAt))
  })

  const off = onFrame('radar', (p) => {
    snapshots.value = p.snapshots
    if (p.doneRules !== undefined) doneRulesRaw.value = p.doneRules
    if (p.thresholds !== undefined) thresholdsRaw.value = p.thresholds
    loading.value = false
  })
  onBeforeUnmount(off)

  function refresh(projectIds: string[] = []): void {
    if (!hostHas(hostFeatures.value, FEATURE_RADAR)) return
    loading.value = true
    send(radarListCmd(projectIds))
  }

  return {
    snapshots: computed(() => snapshots.value),
    projectNames,
    doneRules,
    thresholds: computed(() => thresholds.value ?? DEFAULT_THRESHOLDS),
    updatedAt,
    loading: computed(() => loading.value),
    refresh,
  }
}
