// What the radar settings dialogs (RadarSettingsModal, DoneStatusesModal) edit,
// provided by the screen that opens them: the desktop's radar store
// (views/DeliveryRadarView), or the Remote Control web pane's (the Host's
// settings, written back through `radar_settings_set`). Imports no store, so
// the web bundle stays free of the Tauri API.
import { inject, type InjectionKey } from 'vue'
import type { RadarRole, RadarStage, RadarThresholds, StageMap } from '@/lib/deliveryRadar'
import type { StatusOptionInfo } from '@/lib/radarSettings'

export interface RadarSettingsPort {
  /** Edited in place (`v-model`): the owner persists changes. */
  thresholds: RadarThresholds
  stages: StageMap
  testers: string[]
  hidden: (string | null)[]
  isHidden(login: string | null): boolean
  setHidden(login: string | null, off: boolean): void
  roleOf(login: string): RadarRole
  assigneesFor(projectIds: string[]): string[]
  statusOptionsFor(projectIds: string[]): StatusOptionInfo[]
  setStages(next: Record<string, RadarStage>): void
  setTesters(logins: string[]): void
}

export const RADAR_SETTINGS_KEY: InjectionKey<RadarSettingsPort> = Symbol('radar-settings')

/** The settings the opening screen provided. */
export function useRadarSettings(): RadarSettingsPort {
  const port = inject(RADAR_SETTINGS_KEY, null)
  if (!port) throw new Error('radar settings dialogs need RADAR_SETTINGS_KEY provided')
  return port
}
