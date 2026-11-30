// Unit tests for lib/colorThemes.ts (palette registry) — every registered id
// has CSS and an i18n name in both locales.
// Run: node --test src/lib/__tests__/colorThemes.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { existsSync, readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { COLOR_THEMES, colorThemeLabelKey, resolveColorTheme } from '../colorThemes.ts'

const src = fileURLToPath(new URL('../../', import.meta.url))
const mainCss = readFileSync(`${src}assets/base.css`, 'utf8')

test('ids are unique and default comes first', () => {
  assert.equal(new Set(COLOR_THEMES).size, COLOR_THEMES.length)
  assert.equal(COLOR_THEMES[0], 'default')
})

test('every named theme has light and dark CSS blocks', () => {
  for (const id of COLOR_THEMES.filter((t) => t !== 'default')) {
    const file = `${src}assets/themes/${id}.css`
    const css = existsSync(file) ? readFileSync(file, 'utf8') : mainCss
    assert.ok(css.includes(`[data-theme='${id}']:not(.dark)`), `${id} light`)
    assert.ok(css.includes(`[data-theme='${id}'].dark`), `${id} dark`)
    if (existsSync(file)) assert.ok(mainCss.includes(`@import "./themes/${id}.css";`), `${id} imported`)
  }
})

test('every theme has a name in en and vi', () => {
  for (const loc of ['en', 'vi']) {
    const general = JSON.parse(readFileSync(`${src}i18n/locales/${loc}/settings.json`, 'utf8')).general
    for (const id of COLOR_THEMES) {
      const key = colorThemeLabelKey(id).replace('settings.general.', '')
      assert.equal(typeof general[key], 'string', `${loc} ${key}`)
    }
  }
})

test('label key capitalizes the id', () => {
  assert.equal(colorThemeLabelKey('warmnight'), 'settings.general.colorWarmnight')
})

test('only default, contrast, warmnight and tahoe remain', () => {
  assert.deepEqual([...COLOR_THEMES].sort(), ['contrast', 'default', 'tahoe', 'warmnight'])
})

test('resolveColorTheme keeps known palettes and sends the rest to default', () => {
  for (const id of COLOR_THEMES) assert.equal(resolveColorTheme(id), id)
  for (const gone of ['macos', 'graphite', 'crt', 'midautumn', 'monokai', 'tokyonight', 'nord']) {
    assert.equal(resolveColorTheme(gone), 'default', gone)
  }
  for (const junk of ['', 'Tahoe', 'nope', null, undefined, 3]) assert.equal(resolveColorTheme(junk), 'default')
})

test('retired palettes leave no CSS, i18n name or migration gap behind', () => {
  const migration = readFileSync(`${src}../src-tauri/migrations/0086_retire_color_themes.sql`, 'utf8')
  for (const gone of ['macos', 'graphite', 'crt', 'midautumn', 'monokai', 'tokyonight', 'nord']) {
    assert.ok(!existsSync(`${src}assets/themes/${gone}.css`), gone)
    assert.ok(!mainCss.includes(`[data-theme='${gone}']`), gone)
    assert.ok(migration.includes(`'${gone}'`), `migration ${gone}`)
    for (const loc of ['en', 'vi']) {
      const general = JSON.parse(readFileSync(`${src}i18n/locales/${loc}/settings.json`, 'utf8')).general
      assert.equal(general[colorThemeLabelKey(gone).replace('settings.general.', '')], undefined, `${loc} ${gone}`)
    }
  }
})

test('index.html boot script allows exactly the named palettes', () => {
  const html = readFileSync(`${src}../index.html`, 'utf8')
  const line = html.split('\n').find((l) => l.includes("setAttribute('data-theme'"))
  const ids = [...line.matchAll(/t === '([a-z0-9-]+)'/g)].map((m) => m[1]).sort()
  assert.deepEqual(ids, COLOR_THEMES.filter((t) => t !== 'default').sort())
})
