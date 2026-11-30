import { emit, listen, type UnlistenFn } from '@tauri-apps/api/event'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { invoke } from '@/lib/tauri'
import { parseReadingSize, parseUiScale, stepUiScale } from '@/lib/uiScale'

/**
 * Applies the UI scale (webview zoom) and the reading text size to the current
 * window, and keeps every Devdy window in step: whoever changes a value (the
 * Settings screen, or the main window on ⌘= / ⌘− / ⌘0) persists it and
 * broadcasts it on `APPEARANCE_SCALE_EVENT`; each window's App.vue listens.
 * The desktop mascot (mascot.html) does not mount App.vue, so it never scales.
 */
export const APPEARANCE_SCALE_EVENT = 'appearance://scale'

export interface ScaleSettings {
  ui_scale: string
  reading_text_size: string
}

let appliedZoom: number | null = null

function applyUiScale(raw: string | undefined): void {
  const zoom = parseUiScale(raw) / 100
  if (zoom === appliedZoom) return
  appliedZoom = zoom
  getCurrentWebview()
    .setZoom(zoom)
    .catch(() => {
      // Outside the Tauri shell (browser dev) there is no webview to zoom.
      appliedZoom = null
    })
}

/** Apply both values to this window. Missing values fall back to the defaults. */
export function applyScaleSettings(s: Partial<ScaleSettings> | null | undefined): void {
  applyUiScale(s?.ui_scale)
  // Read by `.markdown-output` / `.slack-body` in assets/base.css.
  document.documentElement.style.setProperty('--reading-font-size', `${parseReadingSize(s?.reading_text_size)}px`)
}

/** Tell every window (this one included) to apply these values. */
export async function broadcastScaleSettings(s: ScaleSettings): Promise<void> {
  try {
    await emit(APPEARANCE_SCALE_EVENT, s)
  } catch {
    applyScaleSettings(s)
  }
}

/** Follow scale changes made in any window. Returns the unlisten function. */
export async function listenScaleSettings(onChange?: (s: ScaleSettings) => void): Promise<UnlistenFn | null> {
  try {
    return await listen<ScaleSettings>(APPEARANCE_SCALE_EVENT, (e) => {
      applyScaleSettings(e.payload)
      onChange?.(e.payload)
    })
  } catch {
    return null
  }
}

/** ⌘= (`1`) / ⌘− (`-1`) / ⌘0 (`0`): persist the next UI scale and broadcast it. */
export async function stepAndPersistUiScale(current: ScaleSettings, direction: -1 | 0 | 1): Promise<void> {
  const next = String(stepUiScale(parseUiScale(current.ui_scale), direction))
  if (next === current.ui_scale) return
  await invoke('update_setting', { key: 'ui_scale', value: next })
  await broadcastScaleSettings({ ...current, ui_scale: next })
}
