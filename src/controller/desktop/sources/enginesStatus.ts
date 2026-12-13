/**
 * Engines-status source (host feature `engines_status`): loads the Host's
 * engine states and disk usage as a read-only snapshot. Install / gc /
 * uninstall remain desktop-only (spec §10).
 */
import { computed, onBeforeUnmount, ref, type ComputedRef, type Ref } from 'vue'
import {
  FEATURE_ENGINES_STATUS,
  enginesStatusCmd,
  hostHas,
  type EnginesStatusKind,
} from '../../protocol'
import { useControllerSession } from '../../session'

export type { EnginesStatusKind }

export interface EnginesStatusSource {
  available: ComputedRef<boolean>
  /** The snapshot from the Host; null until it arrives. */
  status: Ref<EnginesStatusKind | null>
  /** Request the snapshot from the Host. */
  load(): void
}

export function createEnginesStatusSource(): EnginesStatusSource {
  const session = useControllerSession()

  const available = computed(() => hostHas(session.hostFeatures.value, FEATURE_ENGINES_STATUS))
  const status = ref<EnginesStatusKind | null>(null)

  const off = session.onFrame('engines_status', (p) => {
    status.value = p
  })

  onBeforeUnmount(() => off())

  return {
    available,
    status,
    load() {
      if (available.value) session.send(enginesStatusCmd())
    },
  }
}
