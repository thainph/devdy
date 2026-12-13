// Runs as Tauri's beforeBundleCommand. The Claude sidecar is bundled as a plain
// resource directory, so a build from a fresh clone without
// `npm --prefix sidecar install` silently ships an app whose chat fails with
// "Cannot find package '@anthropic-ai/claude-agent-sdk'". Install the deps when
// missing and fail the bundle if the SDK or its native CLI is still absent.
import { execFileSync } from 'node:child_process'
import { existsSync, rmSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'

const sidecarDir = join(dirname(fileURLToPath(import.meta.url)), '..', 'sidecar')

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

const scope = join(sidecarDir, 'node_modules', '@anthropic-ai')
const sdk = join(scope, 'claude-agent-sdk', 'package.json')
const nativeCli = join(scope, `claude-agent-sdk-${process.platform}-${process.arch}`, 'claude')

const ready = () => existsSync(sdk) && existsSync(nativeCli)

if (!ready()) {
  console.log('[ensure-sidecar-deps] sidecar dependencies missing, running npm ci --omit=dev')
  execFileSync('npm', ['ci', '--omit=dev'], { cwd: sidecarDir, stdio: 'inherit' })
}

if (!ready()) {
  console.error(
    `[ensure-sidecar-deps] still missing ${existsSync(sdk) ? nativeCli : sdk}; ` +
      'run `npm --prefix sidecar install` and rebuild',
  )
  process.exit(1)
}
console.log('[ensure-sidecar-deps] sidecar dependencies OK')
