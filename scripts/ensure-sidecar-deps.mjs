// Runs as Tauri's beforeBundleCommand. The Claude sidecar is bundled as a plain
// resource directory, so a build from a fresh clone without
// `npm --prefix sidecar install` silently ships an app whose chat fails with
// "Cannot find package '@anthropic-ai/claude-agent-sdk'". Install the deps when
// missing, prune the bundled-native CLI packages (the binary is downloaded at
// runtime by the Engine Manager instead), and verify the engines manifest.
import { execFileSync } from 'node:child_process'
import { existsSync, readdirSync, rmSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'

const repoRoot = join(dirname(fileURLToPath(import.meta.url)), '..')
const sidecarDir = join(repoRoot, 'sidecar')

// The whole sidecar/ directory is bundled, so any stray install leftovers ship
// inside the app. pnpm moves an npm-made node_modules aside into
// .ignored_node_modules (~650 MB) instead of deleting it: drop it here.
const pnpmLeftover = join(sidecarDir, '.ignored_node_modules')
if (existsSync(pnpmLeftover)) {
  console.log('[ensure-sidecar-deps] removing pnpm leftover sidecar/.ignored_node_modules')
  rmSync(pnpmLeftover, { recursive: true, force: true })
}

// A pnpm-made node_modules is a symlink farm that breaks once copied into the
// bundle; it must be reinstalled with npm.
if (existsSync(join(sidecarDir, 'node_modules', '.pnpm'))) {
  console.error(
    '[ensure-sidecar-deps] sidecar/node_modules was installed by pnpm; ' +
      'run `rm -rf sidecar/node_modules && npm --prefix sidecar install` and rebuild',
  )
  process.exit(1)
}

const sdk = join(sidecarDir, 'node_modules', '@anthropic-ai', 'claude-agent-sdk', 'package.json')

if (!existsSync(sdk)) {
  console.log('[ensure-sidecar-deps] sidecar dependencies missing, running npm ci --omit=dev --omit=optional')
  execFileSync('npm', ['ci', '--omit=dev', '--omit=optional'], { cwd: sidecarDir, stdio: 'inherit' })
}

if (!existsSync(sdk)) {
  console.error(
    `[ensure-sidecar-deps] still missing ${sdk}; ` +
      'run `npm --prefix sidecar install` and rebuild',
  )
  process.exit(1)
}

// Prune platform-native SDK packages — the binary is downloaded at runtime.
const sdkScope = join(sidecarDir, 'node_modules', '@anthropic-ai')
if (existsSync(sdkScope)) {
  for (const entry of readdirSync(sdkScope)) {
    if (entry.startsWith('claude-agent-sdk-')) {
      const nativePkg = join(sdkScope, entry)
      console.log(`[ensure-sidecar-deps] pruning native package ${entry}`)
      rmSync(nativePkg, { recursive: true, force: true })
    }
  }
}

// Verify the engines manifest is consistent with the installed SDK version.
console.log('[ensure-sidecar-deps] verifying engines manifest')
execFileSync('node', [join(repoRoot, 'scripts', 'engines-manifest.mjs'), 'verify'], {
  cwd: repoRoot,
  stdio: 'inherit',
})

// Fail if any native binary slipped through (belt-and-suspenders).
if (existsSync(sdkScope)) {
  for (const entry of readdirSync(sdkScope)) {
    if (entry.startsWith('claude-agent-sdk-')) {
      console.error(`[ensure-sidecar-deps] native binary still present after prune: ${entry}`)
      process.exit(1)
    }
  }
}

console.log('[ensure-sidecar-deps] sidecar dependencies OK')
