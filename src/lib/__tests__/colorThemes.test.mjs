// Unit tests for lib/colorThemes.ts (palette registry) — the registered theme
// has CSS and an i18n name in both locales.
// Run: node --test src/lib/__tests__/colorThemes.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { existsSync, readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { COLOR_THEMES, colorThemeLabelKey, resolveColorTheme } from '../colorThemes.ts'

const src = fileURLToPath(new URL('../../', import.meta.url))
const mainCss = readFileSync(`${src}assets/base.css`, 'utf8')

test('tahoe is the only theme and comes first', () => {
  assert.equal(new Set(COLOR_THEMES).size, COLOR_THEMES.length)
  assert.equal(COLOR_THEMES[0], 'tahoe')
  assert.deepEqual([...COLOR_THEMES], ['tahoe'])
})

test('tahoe has light and dark CSS blocks and is imported by base.css', () => {
  for (const id of COLOR_THEMES) {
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
  assert.equal(colorThemeLabelKey('tahoe'), 'settings.general.colorTahoe')
})

test('resolveColorTheme always returns tahoe', () => {
  for (const v of ['tahoe', 'default', 'contrast', 'warmnight', 'macos', 'nord', '', 'Tahoe', null, undefined, 3]) {
    assert.equal(resolveColorTheme(v), 'tahoe', String(v))
  }
})

test('retired palettes leave no CSS behind', () => {
  for (const gone of ['default', 'contrast', 'warmnight', 'macos', 'graphite', 'crt', 'midautumn', 'monokai', 'tokyonight', 'nord']) {
    assert.ok(!existsSync(`${src}assets/themes/${gone}.css`), `${gone}.css should not exist`)
    assert.ok(!mainCss.includes(`[data-theme='${gone}']`), `no ${gone} blocks in base.css`)
  }
})

test('migration 0087 sets color_theme to tahoe', () => {
  const migration = readFileSync(`${src}../src-tauri/migrations/0087_tahoe_only_theme.sql`, 'utf8')
  assert.ok(migration.includes("'tahoe'"), 'migration mentions tahoe')
  assert.ok(migration.includes("color_theme"), 'migration mentions color_theme')
})

test('index.html boot script always sets data-theme=tahoe', () => {
  const html = readFileSync(`${src}../index.html`, 'utf8')
  // The new boot script uses setAttribute('data-theme', 'tahoe') directly
  assert.ok(html.includes("'data-theme', 'tahoe'"), "boot script sets data-theme=tahoe")
})
