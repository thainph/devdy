// The Settings menu shared by the desktop and the web desktop layout.
// Run: node --test src/lib/__tests__/settingsSections.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { desktopSectionFromQuery, desktopSettingsGroups, webSettingsGroups } from '../settingsSections.ts'

const ids = (groups) => Object.fromEntries(groups.map((g) => [g.id, g.sections.map((s) => s.id)]))
const read = (path) => readFileSync(new URL(`../../${path}`, import.meta.url), 'utf8')

const AI = ['claude', 'codex', 'ai', 'engine', 'browser', 'prompts', 'usage']
/** Browser is desktop-only. */
const WEB_AI = AI.filter((id) => id !== 'browser')
const CODE = ['github', 'gitlab', 'aws', 'azure', 'cloudflare']

test('desktop: four groups, in order', () => {
  assert.deepEqual(desktopSettingsGroups().map((g) => g.id), ['app', 'ai', 'code', 'chat'])
  assert.deepEqual(ids(desktopSettingsGroups()), {
    app: ['general', 'focus', 'devices', 'backup', 'storage'],
    ai: AI,
    code: CODE,
    chat: ['slack', 'discord', 'google', 'inbox'],
  })
})

test('web: the same (without Storage) plus Layout last in App; an older Host has Slack customers instead of Slack and Discord', () => {
  const app = ['general', 'focus', 'devices', 'backup', 'layout']
  assert.deepEqual(ids(webSettingsGroups(true)), { app, ai: WEB_AI, code: CODE, chat: ['slack', 'discord', 'google', 'inbox'] })
  assert.deepEqual(ids(webSettingsGroups(false)), { app, ai: WEB_AI, code: CODE, chat: ['slackCustomers', 'google', 'inbox'] })
})

test('?section= links: every section, the old names, nothing else', () => {
  for (const s of desktopSettingsGroups().flatMap((g) => g.sections)) assert.equal(desktopSectionFromQuery(s.id), s.id)
  assert.equal(desktopSectionFromQuery('remote'), 'devices')
  assert.equal(desktopSectionFromQuery('sync'), 'backup')
  assert.equal(desktopSectionFromQuery('slackCustomers'), 'slack')
  for (const v of ['layout', 'nope', 'constructor', '', null, undefined, ['slack']]) assert.equal(desktopSectionFromQuery(v), undefined)
})

test('every group and section has a name in both languages and an icon', () => {
  const icons = read('components/settings/settingsSectionIcons.ts')
  for (const l of ['en', 'vi']) {
    const messages = Object.fromEntries(
      ['settings', 'remoteDesktop'].map((ns) => [ns, JSON.parse(read(`i18n/locales/${l}/${ns}.json`))]),
    )
    const text = (key) => key.split('.').reduce((o, k) => o?.[k], messages)
    for (const g of [...desktopSettingsGroups(), ...webSettingsGroups(true), ...webSettingsGroups(false)]) {
      for (const { labelKey } of [g, ...g.sections]) assert.equal(typeof text(labelKey), 'string', `${l} ${labelKey}`)
      for (const s of g.sections) assert.match(icons, new RegExp(`^  ${s.id}: \\w+,$`, 'm'))
    }
  }
})
