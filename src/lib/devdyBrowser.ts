// Devdy Browser: the one shared, persistent Chrome every agent's Playwright MCP
// attaches to (docs/devdy-browser-plan.md). Wire types of the `browser_*`
// commands / `browser:status` event and the pure helpers the UI renders with.
// No Vue, no Tauri — tested by __tests__/devdyBrowser.test.mjs.

export type BrowserState = 'stopped' | 'starting' | 'running' | 'stopping' | 'unavailable'

export type BrowserFamily =
  | 'chrome'
  | 'chrome-beta'
  | 'chrome-canary'
  | 'edge'
  | 'brave'
  | 'chromium'
  | 'chrome-for-testing'

export interface BrowserExecutable {
  family: BrowserFamily
  path: string
  version?: string
}

export interface BrowserRestoredTab {
  targetId: string
  title: string
  url: string
}

export interface BrowserStatus {
  state: BrowserState
  /** Why it is unavailable / the last error (no secrets). */
  reason?: string
  pid?: number
  /** The pinned executable. */
  executable?: BrowserExecutable
  headless: boolean
  /** Unowned tabs Chrome restored from the last session (display only). */
  restoredTabs: BrowserRestoredTab[]
  runs: { runId: string; tabs: number }[]
}

export interface BrowserMcpServerStatus {
  serverId: string
  name: string
  status: 'rewritten' | 'skipped' | 'not-playwright'
  reason?: string
}

/** The `browser_*` keys of AppSettings (all strings, like every setting). */
export interface BrowserSettings {
  browser_enabled: string
  browser_consent_dismissed: string
  browser_tab_isolation: string
  browser_steal_focus: string
  browser_close_tabs_after_minutes: string
  browser_idle_close_minutes: string
  browser_executable: string
  browser_family: string
  browser_headless: string
  browser_keep_on_quit: string
}

export type BrowserSettingKey = keyof BrowserSettings

export const BROWSER_SETTING_DEFAULTS: Readonly<BrowserSettings> = Object.freeze({
  browser_enabled: 'false',
  browser_consent_dismissed: 'false',
  browser_tab_isolation: 'true',
  browser_steal_focus: 'false',
  browser_close_tabs_after_minutes: '1440',
  browser_idle_close_minutes: '0',
  browser_executable: '',
  browser_family: '',
  browser_headless: 'false',
  browser_keep_on_quit: 'false',
})

/** The browser settings out of (possibly partial / not yet loaded) app settings, defaults filled in. */
export function browserSettingsOf(all: Partial<Record<string, unknown>> | null | undefined): BrowserSettings {
  const out = { ...BROWSER_SETTING_DEFAULTS }
  if (!all) return out
  for (const key of Object.keys(out) as BrowserSettingKey[]) {
    const v = all[key]
    if (typeof v === 'string') out[key] = v
  }
  return out
}

export const isOn = (v: string | undefined): boolean => v === 'true'

/** A minutes field as typed → the setting value, or null when it isn't a whole number in range. */
export function parseMinutes(input: string | number, max = 525_600): string | null {
  const s = String(input).trim()
  if (!/^\d+$/.test(s)) return null
  const n = Number(s)
  return n <= max ? String(n) : null
}

const FAMILY_NAMES: Record<BrowserFamily, string> = {
  chrome: 'Google Chrome',
  'chrome-beta': 'Google Chrome Beta',
  'chrome-canary': 'Google Chrome Canary',
  edge: 'Microsoft Edge',
  brave: 'Brave',
  chromium: 'Chromium',
  'chrome-for-testing': 'Chrome for Testing',
}

/** Product name of a browser family (not translated); an unknown family shows as is. */
export function familyName(family: string | undefined): string {
  if (!family) return ''
  return FAMILY_NAMES[family as BrowserFamily] ?? family
}

/** "Google Chrome 131.0.6778.86" — the executable's one-line label. */
export function executableLabel(exe: BrowserExecutable | undefined): string {
  if (!exe) return ''
  return exe.version ? `${familyName(exe.family)} ${exe.version}` : familyName(exe.family)
}

/** Picking `next` moves to another profile dir (logins don't carry over) when its family differs. */
export function isFamilySwitch(currentFamily: string | undefined, next: BrowserExecutable): boolean {
  return !!currentFamily && currentFamily !== next.family
}

/** Tabs the run owns in the shared browser (0 when it owns none / no status yet). */
export function runTabCount(status: BrowserStatus | null | undefined, runId: string | null | undefined): number {
  if (!status || !runId) return 0
  return status.runs.find((r) => r.runId === runId)?.tabs ?? 0
}

/** The process is up (or coming up): Restart / Stop make sense. */
export function isLive(state: BrowserState | undefined): boolean {
  return state === 'running' || state === 'starting'
}

export type SkipReason =
  | 'unsupportedVersion'
  | 'notInstalled'
  | 'installFailed'
  | 'envOverride'
  | 'unsupportedArgs'
  | 'disabled'

/**
 * Classify a backend skip reason (free text, see rewrite.rs) so it can be shown
 * translated; null = unknown, show the raw text.
 */
export function skipReasonKind(reason: string | undefined): SkipReason | null {
  const r = (reason ?? '').toLowerCase()
  if (!r) return null
  if (r.includes('could not be installed') || r.includes('install failed')) return 'installFailed'
  if (r.includes('version')) return 'unsupportedVersion'
  if (r.includes('install')) return 'notInstalled'
  if (r.includes('playwright_mcp_') || r.includes('env')) return 'envOverride'
  if (r.includes('is off') || r.includes('disabled') || r.includes('not enabled') || r.includes('consent')) return 'disabled'
  if (r.includes('arg') || r.includes('flag') || r.includes('option') || r.includes('config')) return 'unsupportedArgs'
  return null
}

export interface McpBrowserBadge {
  tone: 'success' | 'warning'
  kind: 'via' | 'skipped'
  reason: SkipReason | null
  /** The backend's own text, for unknown reasons and the tooltip. */
  rawReason: string
}

/** What the MCP detail pane shows for a server; null = not a Playwright server, nothing to show. */
export function mcpBrowserBadge(s: BrowserMcpServerStatus | null | undefined): McpBrowserBadge | null {
  if (!s || s.status === 'not-playwright') return null
  if (s.status === 'rewritten') return { tone: 'success', kind: 'via', reason: null, rawReason: '' }
  return { tone: 'warning', kind: 'skipped', reason: skipReasonKind(s.reason), rawReason: s.reason ?? '' }
}
