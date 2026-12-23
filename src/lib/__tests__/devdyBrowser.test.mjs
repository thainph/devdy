// Unit tests for lib/devdyBrowser.ts (Settings → Browser, MCP pane badge, run chip).
// Run: node --test src/lib/__tests__/devdyBrowser.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  BROWSER_SETTING_DEFAULTS,
  browserSettingsOf,
  executableLabel,
  familyName,
  isFamilySwitch,
  isLive,
  isOn,
  mcpBrowserBadge,
  parseMinutes,
  runTabCount,
  skipReasonKind,
} from '../devdyBrowser.ts'

test('browserSettingsOf fills defaults and keeps saved strings', () => {
  assert.deepEqual(browserSettingsOf(null), { ...BROWSER_SETTING_DEFAULTS })
  const s = browserSettingsOf({ browser_enabled: 'true', browser_idle_close_minutes: '30', theme: 'dark', browser_headless: 1 })
  assert.equal(s.browser_enabled, 'true')
  assert.equal(s.browser_idle_close_minutes, '30')
  assert.equal(s.browser_headless, 'false', 'non-string values fall back to the default')
  assert.equal(s.browser_tab_isolation, 'true')
  assert.equal(s.browser_close_tabs_after_minutes, '1440')
  assert.equal('theme' in s, false)
})

test('isOn only for "true"', () => {
  assert.equal(isOn('true'), true)
  assert.equal(isOn('false'), false)
  assert.equal(isOn(''), false)
  assert.equal(isOn(undefined), false)
})

test('parseMinutes accepts whole non-negative numbers in range', () => {
  assert.equal(parseMinutes('0'), '0')
  assert.equal(parseMinutes(' 1440 '), '1440')
  assert.equal(parseMinutes(30), '30')
  assert.equal(parseMinutes('007'), '7')
  for (const bad of ['', '-1', '1.5', 'abc', '1e3', '999999999']) assert.equal(parseMinutes(bad), null, bad)
})

test('familyName / executableLabel', () => {
  assert.equal(familyName('chrome'), 'Google Chrome')
  assert.equal(familyName('edge'), 'Microsoft Edge')
  assert.equal(familyName('vivaldi'), 'vivaldi')
  assert.equal(familyName(undefined), '')
  assert.equal(executableLabel({ family: 'brave', path: '/x', version: '1.2' }), 'Brave 1.2')
  assert.equal(executableLabel({ family: 'chromium', path: '/x' }), 'Chromium')
  assert.equal(executableLabel(undefined), '')
})

test('isFamilySwitch: only when a family is pinned and differs', () => {
  const edge = { family: 'edge', path: '/e' }
  assert.equal(isFamilySwitch('chrome', edge), true)
  assert.equal(isFamilySwitch('edge', edge), false)
  assert.equal(isFamilySwitch('', edge), false)
  assert.equal(isFamilySwitch(undefined, edge), false)
})

test('runTabCount reads the run row', () => {
  const status = { state: 'running', headless: false, restoredTabs: [], runs: [{ runId: 'a', tabs: 3 }, { runId: 'b', tabs: 0 }] }
  assert.equal(runTabCount(status, 'a'), 3)
  assert.equal(runTabCount(status, 'b'), 0)
  assert.equal(runTabCount(status, 'c'), 0)
  assert.equal(runTabCount(null, 'a'), 0)
  assert.equal(runTabCount(status, null), 0)
})

test('isLive', () => {
  assert.equal(isLive('running'), true)
  assert.equal(isLive('starting'), true)
  for (const s of ['stopped', 'stopping', 'unavailable', undefined]) assert.equal(isLive(s), false)
})

test('skipReasonKind classifies backend reasons', () => {
  assert.equal(skipReasonKind('unsupported version'), 'unsupportedVersion')
  assert.equal(skipReasonKind('tested spec not installed yet'), 'notInstalled')
  assert.equal(skipReasonKind('PLAYWRIGHT_MCP_HEADLESS is set'), 'envOverride')
  assert.equal(skipReasonKind('unsupported arg --user-data-dir'), 'unsupportedArgs')
  assert.equal(skipReasonKind('Devdy Browser disabled'), 'disabled')
  // The exact backend texts (browser/commands.rs, rewrite.rs).
  assert.equal(skipReasonKind('Devdy Browser is off'), 'disabled')
  assert.equal(skipReasonKind('tested @playwright/mcp is being installed'), 'notInstalled')
  assert.equal(skipReasonKind('tested @playwright/mcp could not be installed'), 'installFailed')
  assert.equal(skipReasonKind('unsupported version 0.0.40'), 'unsupportedVersion')
  assert.equal(skipReasonKind('unsupported argument --config'), 'unsupportedArgs')
  assert.equal(skipReasonKind('environment variable PLAYWRIGHT_MCP_HEADLESS is set'), 'envOverride')
  assert.equal(skipReasonKind('something else'), null)
  assert.equal(skipReasonKind(undefined), null)
  assert.equal(skipReasonKind(''), null)
})

test('mcpBrowserBadge', () => {
  assert.equal(mcpBrowserBadge(null), null)
  assert.equal(mcpBrowserBadge({ serverId: '1', name: 'x', status: 'not-playwright' }), null)
  assert.deepEqual(mcpBrowserBadge({ serverId: '1', name: 'pw', status: 'rewritten' }), {
    tone: 'success', kind: 'via', reason: null, rawReason: '',
  })
  assert.deepEqual(mcpBrowserBadge({ serverId: '1', name: 'pw', status: 'skipped', reason: 'unsupported arg --isolated' }), {
    tone: 'warning', kind: 'skipped', reason: 'unsupportedArgs', rawReason: 'unsupported arg --isolated',
  })
  assert.deepEqual(mcpBrowserBadge({ serverId: '1', name: 'pw', status: 'skipped' }), {
    tone: 'warning', kind: 'skipped', reason: null, rawReason: '',
  })
})
