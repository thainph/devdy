// Every literal i18n key the Remote Control web client uses resolves in the
// namespaces its layout loads (en and vi): a missing key renders as raw text
// ("common.loadFailed"), which `pnpm check:i18n` does not catch.
// Run: node --test src/lib/__tests__/controllerI18nKeys.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync, readdirSync, statSync } from 'node:fs'
import { join, relative } from 'node:path'

const ROOT = new URL('../../../', import.meta.url).pathname
const LOCALES = join(ROOT, 'src/i18n/locales')

/** The namespaces a glob in src/i18n/<file>.ts registers (`{a,b,c}.json`). */
function globNamespaces(file) {
  const src = readFileSync(join(ROOT, 'src/i18n', file), 'utf8')
  const m = /\.\/locales\/en\/\{([^}]+)\}\.json/.exec(src)
  assert.ok(m, `no locale glob in ${file}`)
  return m[1].split(',')
}

const PHONE = globNamespaces('controller.ts')
// The desktop layout loads its own namespaces on top of the phone's.
const DESKTOP = [...PHONE, ...globNamespaces('controllerDesktop.ts')]

function messages(locale, namespaces) {
  const out = {}
  for (const ns of namespaces) out[ns] = JSON.parse(readFileSync(join(LOCALES, locale, `${ns}.json`), 'utf8'))
  return out
}

function has(tree, key) {
  let node = tree
  for (const part of key.split('.')) {
    if (!node || typeof node !== 'object' || !(part in node)) return false
    node = node[part]
  }
  return typeof node === 'string'
}

function files(dir) {
  const out = []
  for (const name of readdirSync(dir)) {
    const p = join(dir, name)
    if (statSync(p).isDirectory()) {
      if (name !== 'testing') out.push(...files(p))
    } else if (/\.(vue|ts)$/.test(name)) out.push(p)
  }
  return out
}

/** Literal keys: t('a.b'), t("a.b"), $t('a.b'). */
function keysIn(src) {
  const out = new Set()
  for (const m of src.matchAll(/\$?\bt\(\s*(['"])([a-zA-Z][\w-]*(?:\.[\w-]+)+)\1/g)) out.add(m[2])
  return out
}

// Shared components the desktop layout mounts outside src/controller/desktop.
const DESKTOP_SHARED = [
  'src/components/sidePanels/WorkerSidePanelFrame.vue',
  'src/components/sidePanels/MessagesSidePanel.vue',
  'src/components/conductor/ConductorWorkerList.vue',
].map((f) => join(ROOT, f))

for (const [label, list, namespaces] of [
  ['desktop layout', files(join(ROOT, 'src/controller/desktop')), DESKTOP],
  ['desktop layout (shared side panels)', DESKTOP_SHARED, DESKTOP],
  ['phone layout', files(join(ROOT, 'src/controller/components')), PHONE],
]) {
  test(`${label}: every literal i18n key exists in en and vi`, () => {
    const trees = { en: messages('en', namespaces), vi: messages('vi', namespaces) }
    const missing = []
    for (const file of list) {
      for (const key of keysIn(readFileSync(file, 'utf8'))) {
        for (const locale of ['en', 'vi']) {
          if (!has(trees[locale], key)) missing.push(`${locale} ${key} (${relative(ROOT, file)})`)
        }
      }
    }
    assert.deepEqual(missing, [])
  })
}
