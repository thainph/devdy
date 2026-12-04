/**
 * The desktop settings the web Settings page edits (host feature
 * `app_settings`): run defaults, AI & translation, usage & budget (one key →
 * value map, written back like the desktop's auto-save: the changed keys,
 * debounced), the saved prompt library (each add / edit / delete / reorder its
 * own command) and the devices that get notifications.
 */
import { computed, onBeforeUnmount, ref, type ComputedRef, type Ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { useToast } from '@/composables/useToast'
import { changedSettings } from '@/lib/remoteDesktop/appSettings'
import {
  appSettingsGetCmd,
  appSettingsSetCmd,
  devicesListCmd,
  FEATURE_APP_SETTINGS,
  hostHas,
  savedPromptAddCmd,
  savedPromptDeleteCmd,
  savedPromptsReorderCmd,
  savedPromptUpdateCmd,
  type CmdPayload,
  type PushDeviceWire,
  type SavedPromptInfo,
} from '../../protocol'
import { useControllerSession } from '../../session'

/** Same pause as the desktop's auto-save before writing. */
const SAVE_DEBOUNCE_MS = 400

export interface AppSettingsSource {
  available: ComputedRef<boolean>
  /** The Host's values; null until they arrive. */
  settings: Ref<Record<string, string> | null>
  /** The values on screen (edited in place). */
  draft: Ref<Record<string, string>>
  devices: Ref<PushDeviceWire[] | null>
  /** The Host's prompt library (the composer's). */
  prompts: ComputedRef<SavedPromptInfo[]>
  load(): void
  loadDevices(): void
  /** Write what changed in `draft` (debounced). */
  scheduleSave(): void
  addPrompt(p: SavedPromptInfo): Promise<boolean>
  updatePrompt(p: SavedPromptInfo): Promise<boolean>
  deletePrompt(id: string): Promise<boolean>
  reorderPrompts(ids: string[]): Promise<boolean>
}

export function createAppSettingsSource(): AppSettingsSource {
  const session = useControllerSession()
  const { t } = useI18n()
  const { toast } = useToast()

  const available = computed(() => hostHas(session.hostFeatures.value, FEATURE_APP_SETTINGS))
  const settings = ref<Record<string, string> | null>(null)
  const draft = ref<Record<string, string>>({})
  const devices = ref<PushDeviceWire[] | null>(null)
  let saveTimer: ReturnType<typeof setTimeout> | null = null

  const offSettings = session.onFrame('app_settings', (p) => {
    settings.value = p.settings
    // Keep an edit not written yet; take everything else from the Host.
    draft.value = saveTimer ? { ...p.settings, ...changedSettings(p.settings, draft.value) } : { ...p.settings }
  })
  const offDevices = session.onFrame('devices', (p) => (devices.value = p.devices))

  /** Send `cmd`; resolves with the Host's verdict (a refusal toasts its reason). */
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

  async function flush(): Promise<void> {
    saveTimer = null
    if (!settings.value) return
    const changed = changedSettings(settings.value, draft.value)
    if (!Object.keys(changed).length) return
    if (await write(appSettingsSetCmd(changed))) toast.success(t('settings.toast.saved'))
  }

  onBeforeUnmount(() => {
    offSettings()
    offDevices()
    // Don't lose an edit made within the debounce window before leaving.
    if (saveTimer) {
      clearTimeout(saveTimer)
      void flush()
    }
  })

  return {
    available,
    settings,
    draft,
    devices,
    prompts: computed(() => session.runStore.state.savedPrompts),
    load() {
      if (available.value) session.send(appSettingsGetCmd())
    },
    loadDevices() {
      if (available.value) session.send(devicesListCmd())
    },
    scheduleSave() {
      if (saveTimer) clearTimeout(saveTimer)
      saveTimer = setTimeout(() => void flush(), SAVE_DEBOUNCE_MS)
    },
    addPrompt: (p) => write(savedPromptAddCmd(p.id, p.title, p.body)),
    updatePrompt: (p) => write(savedPromptUpdateCmd(p.id, p.title, p.body)),
    deletePrompt: (id) => write(savedPromptDeleteCmd(id)),
    reorderPrompts: (ids) => write(savedPromptsReorderCmd(ids)),
  }
}
