import { defineStore } from 'pinia'
import { ref } from 'vue'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { invoke } from '@/lib/tauri'
import { useAppSettingsStore } from '@/stores/appSettings'
import type { BrowserSettingKey, BrowserStatus } from '@/lib/devdyBrowser'

/**
 * Live status of the shared Devdy Browser (`browser_status` + the
 * `browser:status` event, emitted on every state change), shared by Settings →
 * Browser and the run view's tabs chip. Also the one writer of the `browser_*`
 * settings outside SettingsView's own form.
 */
export const useDevdyBrowserStore = defineStore('devdyBrowser', () => {
  const status = ref<BrowserStatus | null>(null)
  const loadError = ref<string | null>(null)
  let unlisten: UnlistenFn | null = null
  let listening: Promise<void> | null = null

  async function refresh() {
    try {
      status.value = await invoke<BrowserStatus>('browser_status')
      loadError.value = null
    } catch (e) {
      loadError.value = String(e)
    }
  }

  /** Subscribe once (app lifetime) and read the current status. */
  function ensureListening(): Promise<void> {
    listening ??= (async () => {
      try {
        unlisten = await listen<BrowserStatus>('browser:status', (e) => {
          status.value = e.payload
        })
      } catch {
        listening = null // no Tauri (tests / web): try again next time
      }
      await refresh()
    })()
    return listening
  }

  function dispose() {
    unlisten?.()
    unlisten = null
    listening = null
  }

  /** Persist one browser setting and refresh the shared settings mirror. */
  async function setSetting(key: BrowserSettingKey, value: string) {
    await invoke('update_setting', { key, value })
    await useAppSettingsStore().refresh().catch(() => {})
  }

  return { status, loadError, refresh, ensureListening, dispose, setSetting }
})
