// Bundle guard for the standalone Controller web client (controller.html).
//
// index.html (the Tauri app) and controller.html build in ONE Rollup graph, so a
// shared chunk can silently pull Tauri code into the Controller — which runs in
// a plain browser and must never load `@tauri-apps/*` or `src/lib/tauri.ts`.
// ESLint only sees direct imports; this walks every chunk reachable from the
// controller entry (static and dynamic imports) and fails the build on a leak.
// It also fails when the Playwright fake connection reaches a non-fake build.
//
// Wired as a Vite plugin in vite.config.ts (runs on every `vite build`, so
// `pnpm build:vite`, CI and `tauri build`). Unit-tested in
// src/lib/__tests__/controllerBundleGuard.test.mjs.

/** Module ids the Controller bundle must never contain. */
export const FORBIDDEN = [
  { re: /[\\/]node_modules[\\/](?:\.pnpm[\\/][^\\/]+[\\/]node_modules[\\/])?@tauri-apps[\\/]/, why: '@tauri-apps/* (Tauri API)' },
  { re: /[\\/]src[\\/]lib[\\/]tauri\.ts$/, why: 'src/lib/tauri.ts (Tauri invoke)' },
]

/** Only a `--mode fake` build may carry the Playwright fake. */
export const FAKE_ONLY = [{ re: /[\\/]src[\\/]controller[\\/]testing[\\/]/, why: 'src/controller/testing/* (Playwright fake)' }]

/** The entry chunk Rollup emitted for `controller.html`, or null. */
export function controllerEntry(bundle) {
  for (const out of Object.values(bundle)) {
    if (out.type === 'chunk' && out.isEntry && /[\\/]controller\.html$/.test(out.facadeModuleId ?? '')) return out
  }
  return null
}

/** Every chunk reachable from `entry` (`dynamic`: through dynamic imports too). */
export function reachableChunks(bundle, entry, dynamic = true) {
  const seen = new Map()
  const stack = [entry]
  while (stack.length) {
    const chunk = stack.pop()
    if (!chunk || seen.has(chunk.fileName)) continue
    seen.set(chunk.fileName, chunk)
    const next = dynamic ? [...chunk.imports, ...chunk.dynamicImports] : chunk.imports
    for (const file of next) {
      const out = bundle[file]
      if (out?.type === 'chunk') stack.push(out)
    }
  }
  return [...seen.values()]
}

/**
 * Check a Rollup output bundle. Returns `{ violations, initialBytes }`:
 * `violations` lists `{ chunk, module, why }` (empty = clean); `initialBytes` is
 * the JS the phone downloads before anything lazy (entry + static imports).
 */
export function checkControllerBundle(bundle, { allowFake = false } = {}) {
  const entry = controllerEntry(bundle)
  if (!entry) return { violations: [{ chunk: '-', module: '-', why: 'controller.html entry chunk not found' }], initialBytes: 0 }
  const rules = allowFake ? FORBIDDEN : [...FORBIDDEN, ...FAKE_ONLY]
  const violations = []
  for (const chunk of reachableChunks(bundle, entry)) {
    for (const id of Object.keys(chunk.modules ?? {})) {
      const hit = rules.find((r) => r.re.test(id))
      if (hit) violations.push({ chunk: chunk.fileName, module: id, why: hit.why })
    }
  }
  const initialBytes = reachableChunks(bundle, entry, false).reduce((n, c) => n + (c.code?.length ?? 0), 0)
  return { violations, initialBytes }
}

/** Vite plugin: fail the build on a leak, report the phone's initial JS size. */
export function controllerBundleGuard({ mode } = {}) {
  return {
    name: 'devdy:controller-bundle-guard',
    apply: 'build',
    generateBundle(_options, bundle) {
      const { violations, initialBytes } = checkControllerBundle(bundle, { allowFake: mode === 'fake' })
      if (violations.length) {
        const lines = violations.map((v) => `  ${v.chunk}: ${v.module} — ${v.why}`)
        this.error(`Controller bundle guard: forbidden code reachable from controller.html\n${lines.join('\n')}`)
      }
      console.info(`controller bundle guard: clean; phone initial JS ${(initialBytes / 1024).toFixed(1)} KiB`)
    },
  }
}
