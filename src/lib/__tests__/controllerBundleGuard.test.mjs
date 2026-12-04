// Unit tests for scripts/controller-bundle-guard.mjs (the Controller bundle guard).
// Run: node --test src/lib/__tests__/controllerBundleGuard.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { checkControllerBundle, reachableChunks } from '../../../scripts/controller-bundle-guard.mjs'

const ROOT = '/repo'

function chunk(fileName, modules, { entry = null, imports = [], dynamicImports = [] } = {}) {
  return {
    type: 'chunk',
    fileName,
    isEntry: !!entry,
    facadeModuleId: entry,
    imports,
    dynamicImports,
    modules: Object.fromEntries(modules.map((m) => [`${ROOT}/${m}`, {}])),
    code: 'x'.repeat(100),
  }
}

function bundle(...chunks) {
  return Object.fromEntries(chunks.map((c) => [c.fileName, c]))
}

test('a clean controller graph passes and sizes only the static part', () => {
  const b = bundle(
    chunk('controller.js', ['src/controller/main.ts'], { entry: `${ROOT}/controller.html`, imports: ['vue.js'], dynamicImports: ['desktop.js'] }),
    chunk('vue.js', ['node_modules/vue/index.js']),
    chunk('desktop.js', ['src/controller/desktop/DesktopApp.vue']),
    chunk('main.js', ['src/main.ts', 'node_modules/@tauri-apps/api/core.js'], { entry: `${ROOT}/index.html` }),
  )
  const { violations, initialBytes } = checkControllerBundle(b)
  assert.deepEqual(violations, [])
  assert.equal(initialBytes, 200)
})

test('Tauri code in a shared chunk, even behind a dynamic import, fails', () => {
  const b = bundle(
    chunk('controller.js', ['src/controller/main.ts'], { entry: `${ROOT}/controller.html`, dynamicImports: ['lazy.js'] }),
    chunk('lazy.js', ['src/components/Leaf.vue'], { imports: ['shared.js'] }),
    chunk('shared.js', [
      'node_modules/.pnpm/@tauri-apps+api@2.0.0/node_modules/@tauri-apps/api/core.js',
      'src/lib/tauri.ts',
    ]),
  )
  const { violations } = checkControllerBundle(b)
  assert.deepEqual(
    violations.map((v) => [v.chunk, v.why]),
    [
      ['shared.js', '@tauri-apps/* (Tauri API)'],
      ['shared.js', 'src/lib/tauri.ts (Tauri invoke)'],
    ],
  )
})

test('the Playwright fake is allowed only in a fake build', () => {
  const b = bundle(chunk('controller.js', ['src/controller/testing/fakeConnection.ts'], { entry: `${ROOT}/controller.html` }))
  assert.equal(checkControllerBundle(b).violations.length, 1)
  assert.equal(checkControllerBundle(b, { allowFake: true }).violations.length, 0)
})

test('a missing controller entry is reported', () => {
  const b = bundle(chunk('main.js', ['src/main.ts'], { entry: `${ROOT}/index.html` }))
  assert.match(checkControllerBundle(b).violations[0].why, /entry chunk not found/)
})

test('reachableChunks follows cycles once', () => {
  const a = chunk('a.js', [], { imports: ['b.js'] })
  const b = chunk('b.js', [], { imports: ['a.js'] })
  assert.deepEqual(reachableChunks(bundle(a, b), a).map((c) => c.fileName).sort(), ['a.js', 'b.js'])
})
