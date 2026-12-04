// What the radar settings dialogs (RadarSettingsModal, DoneStatusesModal) edit:
// the desktop's radar store by default; the Remote Control web pane provides
// its own (the Host's settings, written back through `radar_settings_set`).
import { inject, type InjectionKey } from 'vue'
import type { RadarRole, RadarStage, RadarThresholds, StageMap } from '@/lib/deliveryRadar'
import type { StatusOptionInfo } from '@/lib/radarSettings'
import { useDeliveryRadarStore } from '@/stores/deliveryRadar'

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

/** The provided settings, else the desktop store. */
export function useRadarSettings(): RadarSettingsPort {
  return inject(RADAR_SETTINGS_KEY, null) ?? useDeliveryRadarStore()
}
