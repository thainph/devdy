// Appearance of the phone Controller: the desktop's look — light / dark /
// system / time-of-day schedule, Tahoe tone, softness, Increase contrast and
// Reduce transparency — unless this device overrides it locally. Resolved
// with the desktop's own functions (appAppearance.ts, appearanceSchedule.ts,
// themeCache.ts), so both ends agree. The phone always uses the macOS Tahoe
// skin — the Host's `color_theme` is ignored. Pure logic, no DOM (see
// src/controller/appearance.ts for applying it).

import {
  DEFAULT_CONTRAST,
  DEFAULT_SCHEDULE,
  DEFAULT_SOFTNESS,
  DEFAULT_TONE,
  normalizeContrast,
  normalizeSoftness,
  normalizeTone,
  type AppearanceMode,
  type ContrastPref,
  type ResolvedAppearance,
  type ScheduleSlot,
  type Softness,
  type TahoeTone,
} from './appearanceContract.ts'
import { resolveAppearance } from './appAppearance.ts'
import { parseSchedule } from './appearanceSchedule.ts'
import { normalizeTransparency, type TransparencyPref } from './themeCache.ts'

export const FOLLOW_HOST = 'host'
type FollowHost = typeof FOLLOW_HOST

/** The modes this device can pick for itself. */
export const THEME_MODES = ['light', 'dark', 'system'] as const

/** The desktop's eye-comfort settings; an older Host does not send them. */
export interface HostLook {
  tone: TahoeTone
  softness: Softness
  contrast: ContrastPref
  schedule: ScheduleSlot[]
  reduceTransparency: TransparencyPref
}

/** The Host's appearance, from its `appearance` frame or this device's copy of it. */
export interface Appearance {
  /** `light` / `dark` / `system`, or `schedule` (only alongside `look`). */
  theme: string
  /** Null from a Host that only mirrors light / dark. */
  look: HostLook | null
}

/** This device's own choices; each field is a value or {@link FOLLOW_HOST}. */
export interface AppearanceOverride {
  theme: (typeof THEME_MODES)[number] | FollowHost
  tone: TahoeTone | FollowHost
  softness: Softness | FollowHost
  contrast: ContrastPref | FollowHost
  reduceTransparency: TransparencyPref | FollowHost
}

export const NO_OVERRIDE: AppearanceOverride = {
  theme: FOLLOW_HOST,
  tone: FOLLOW_HOST,
  softness: FOLLOW_HOST,
  contrast: FOLLOW_HOST,
  reduceTransparency: FOLLOW_HOST,
}

/** The look used before any Host has been seen (matches the desktop default). */
export const DEFAULT_APPEARANCE: Appearance = { theme: 'system', look: null }

/** Everything needed to paint this device, after the override is applied. */
export interface ControllerLook {
  mode: AppearanceMode
  tone: TahoeTone
  softness: Softness
  contrast: ContrastPref
  schedule: ScheduleSlot[]
  reduceTransparency: TransparencyPref
  /**
   * Write the Tahoe palette (tone / softness / contrast tokens). False for a
   * Host that only mirrors light / dark with nothing overridden here: the
   * stylesheet's own light / dark palette shows, as it always has.
   */
  tokens: boolean
}

function isThemeMode(value: unknown): value is (typeof THEME_MODES)[number] {
  return typeof value === 'string' && (THEME_MODES as readonly string[]).includes(value)
}

/** Read a Host frame or a stored Host appearance; an unknown mode means `system`. */
export function parseAppearance(raw: unknown): Appearance | null {
  if (!raw || typeof raw !== 'object') return null
  const o = raw as Record<string, unknown>
  // `tone` marks a Host that sends the eye-comfort settings.
  const look: HostLook | null =
    typeof o.tone === 'string'
      ? {
          tone: normalizeTone(o.tone),
          softness: normalizeSoftness(o.softness),
          contrast: normalizeContrast(o.contrast),
          schedule: parseSchedule(o.schedule),
          reduceTransparency: normalizeTransparency(o.reduce_transparency),
        }
      : null
  const theme = isThemeMode(o.theme) || (look && o.theme === 'schedule') ? o.theme : DEFAULT_APPEARANCE.theme
  return { theme, look }
}

/** A Host appearance in the frame's own shape, for storing (read back with {@link parseAppearance}). */
export function storedAppearance(a: Appearance): Record<string, unknown> {
  if (!a.look) return { theme: a.theme }
  return {
    theme: a.theme,
    tone: a.look.tone,
    softness: a.look.softness,
    contrast: a.look.contrast,
    schedule: a.look.schedule,
    reduce_transparency: a.look.reduceTransparency,
  }
}

function pick<T>(value: unknown, normalize: (v: unknown) => T): T | FollowHost {
  // A normalizer maps junk to its default, so only a value that survives it is kept.
  return value !== FOLLOW_HOST && value !== undefined && normalize(value) === value ? (value as T) : FOLLOW_HOST
}

/** Read a stored override; an unknown or missing field falls back to the Host. */
export function parseOverride(raw: unknown): AppearanceOverride {
  if (!raw || typeof raw !== 'object') return { ...NO_OVERRIDE }
  const o = raw as Record<string, unknown>
  return {
    theme: isThemeMode(o.theme) ? o.theme : FOLLOW_HOST,
    tone: pick(o.tone, normalizeTone),
    softness: pick(o.softness, normalizeSoftness),
    contrast: pick(o.contrast, normalizeContrast),
    reduceTransparency: pick(o.reduceTransparency, normalizeTransparency),
  }
}

function own<T>(value: T | FollowHost, host: T): T {
  return value === FOLLOW_HOST ? host : value
}

/** What to paint: each override field wins over the Host's. */
export function resolveLook(host: Appearance | null, override: AppearanceOverride): ControllerLook {
  const h = host ?? DEFAULT_APPEARANCE
  const look = h.look
  return {
    mode: own(override.theme, h.theme as AppearanceMode),
    tone: own(override.tone, look?.tone ?? DEFAULT_TONE),
    softness: own(override.softness, look?.softness ?? DEFAULT_SOFTNESS),
    contrast: own(override.contrast, look?.contrast ?? DEFAULT_CONTRAST),
    schedule: look?.schedule ?? DEFAULT_SCHEDULE.map((s) => ({ ...s })),
    reduceTransparency: own(override.reduceTransparency, look?.reduceTransparency ?? 'system'),
    tokens:
      look !== null ||
      override.tone !== FOLLOW_HOST ||
      override.softness !== FOLLOW_HOST ||
      override.contrast !== FOLLOW_HOST,
  }
}

/** The concrete appearance at `now` on this device's clock and OS settings. */
export function resolveControllerAppearance(
  look: ControllerLook,
  now: Date,
  osDark: boolean,
  osMoreContrast: boolean,
): ResolvedAppearance {
  return resolveAppearance(
    {
      theme: look.mode,
      tahoe_tone: look.tone,
      tahoe_softness: String(look.softness),
      increase_contrast: look.contrast,
    },
    look.schedule,
    now,
    osDark,
    osMoreContrast,
  )
}
