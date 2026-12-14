/**
 * Settings mirror source (host feature `settings_mirror`): loads the Host's
 * account and engine settings as a read-only snapshot, and exposes write
 * actions for the Claude default account and auto-balance. The default engine
 * and models are edited in AI & Models over app_settings (one source, as on
 * the desktop).
 */
import { computed, onBeforeUnmount, ref, type ComputedRef, type Ref } from 'vue'
import { useToast } from '@/composables/useToast'
import {
  FEATURE_SETTINGS_MIRROR,
  hostHas,
  settingsSetClaudeAutoBalanceCmd,
  settingsSetCodexAutoBalanceCmd,
  settingsSetDefaultClaudeAccountCmd,
  settingsSetDefaultCodexAccountCmd,
  settingsSnapshotCmd,
  type CmdPayload,
  type SettingsSnapshotKind,
} from '../../protocol'
import { useControllerSession } from '../../session'

export type { SettingsSnapshotKind }

export interface SettingsSnapshotSource {
  available: ComputedRef<boolean>
  /** The snapshot from the Host; null until it arrives. */
  snapshot: Ref<SettingsSnapshotKind | null>
  /** Request the snapshot from the Host. */
  load(): void
  setDefaultClaudeAccount(accountId: string): Promise<boolean>
  setClaudeAutoBalance(enabled: boolean): Promise<boolean>
  setDefaultCodexAccount(accountId: string): Promise<boolean>
  setCodexAutoBalance(enabled: boolean): Promise<boolean>
}

export function createSettingsSnapshotSource(): SettingsSnapshotSource {
  const session = useControllerSession()
  const { toast } = useToast()

  const available = computed(() => hostHas(session.hostFeatures.value, FEATURE_SETTINGS_MIRROR))
  const snapshot = ref<SettingsSnapshotKind | null>(null)

  const off = session.onFrame('settings_snapshot', (p) => {
    snapshot.value = p
  })

  onBeforeUnmount(() => off())

  function write(cmd: CmdPayload): Promise<boolean> {
    return new Promise((resolve) => {
      const sent = session.send(cmd, (accepted, reason) => {
        if (!accepted) toast.error(session.errors.describe(reason ?? null))
        resolve(accepted)
      })
      if (!sent) {
        toast.error(session.errors.describe('connection_lost'))
        resolve(false)
      }
    })
  }

  return {
    available,
    snapshot,
    load() {
      if (available.value) session.send(settingsSnapshotCmd())
    },
    setDefaultClaudeAccount: (id) => write(settingsSetDefaultClaudeAccountCmd(id)),
    setClaudeAutoBalance: (enabled) => write(settingsSetClaudeAutoBalanceCmd(enabled)),
    setDefaultCodexAccount: (id) => write(settingsSetDefaultCodexAccountCmd(id)),
    setCodexAutoBalance: (enabled) => write(settingsSetCodexAutoBalanceCmd(enabled)),
  }
}
