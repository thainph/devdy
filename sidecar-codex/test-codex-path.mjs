// The codex binary is the managed one Devdy passes in DEVDY_CODEX_PATH: without
// it the sidecar refuses to start (no `codex` from PATH), and the managed
// install's extra dirs (DEVDY_CODEX_EXTRA_PATH, e.g. its `rg`) go on the
// app-server's PATH right behind the shim dir Rust names (DEVDY_SHIM_BIN_DIR),
// or last without it.
import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'
import { chmodSync, existsSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import assert from 'node:assert/strict'

const here = dirname(fileURLToPath(import.meta.url))
const work = mkdtempSync(join(tmpdir(), 'devdy-codex-path-'))

// `until` (optional): resolve the stdin close on it, so codex gets to start.
function run(env, until) {
  return new Promise((resolve, reject) => {
    const base = { ...process.env }
    for (const k of ['DEVDY_CODEX_PATH', 'DEVDY_CODEX_EXTRA_PATH', 'DEVDY_SHIM_BIN_DIR', 'DEVDY_ENGINE_LEASE_FDS', 'DEVDY_RESUME_SESSION', 'DEVDY_CODEX_MCP']) delete base[k]
    const child = spawn(process.execPath, [join(here, 'index.mjs')], {
      cwd: work,
      stdio: ['pipe', 'pipe', 'inherit'],
      env: { ...base, ...env },
    })
    let out = ''
    child.stdout.on('data', (c) => { out += c })
    const timer = setTimeout(() => { child.kill('SIGKILL'); reject(new Error('sidecar hung')) }, 15_000)
    child.on('exit', (code) => {
      clearTimeout(timer)
      const messages = out.split('\n').filter(Boolean).map((l) => { try { return JSON.parse(l) } catch { return null } }).filter(Boolean)
      resolve({ code, messages })
    })
    if (!until) return child.stdin.end()
    const poll = setInterval(() => {
      if (until()) { clearInterval(poll); child.stdin.end() }
    }, 20)
    child.on('exit', () => clearInterval(poll))
  })
}

// 1. No managed binary → a clear error, never a `codex` from PATH.
{
  const { code, messages } = await run({})
  assert.equal(code, 1)
  const err = messages.find((m) => m.type === '_devdy_error')
  assert.ok(err && /DEVDY_CODEX_PATH/.test(err.error), JSON.stringify(messages))
  console.log('ok   missing DEVDY_CODEX_PATH fails with a clear error')
}

// 2. No shim dir named: the extra dirs go last (they shadow nothing).
{
  const seen = join(work, 'path.txt')
  const fake = join(work, 'codex')
  writeFileSync(fake, `#!/bin/sh\nprintf '%s' "$PATH" > '${seen}.tmp' && mv '${seen}.tmp' '${seen}'\nexit 0\n`)
  chmodSync(fake, 0o755)
  await run(
    { DEVDY_CODEX_PATH: fake, DEVDY_CODEX_EXTRA_PATH: '/managed/codex-path', PATH: '/usr/bin:/bin' },
    () => existsSync(seen),
  )
  const path = readFileSync(seen, 'utf8')
  assert.equal(path, '/usr/bin:/bin:/managed/codex-path')
  console.log('ok   without DEVDY_SHIM_BIN_DIR, DEVDY_CODEX_EXTRA_PATH is appended')
}

// 3. The shim dir Rust names in DEVDY_SHIM_BIN_DIR is on PATH: the codex extra
//    dir goes right AFTER it, so shims always shadow same-named tools. A dir
//    that merely looks like a shim dir (holds git-credential-devdy) but is not
//    the named one does not move it.
{
  const { mkdtempSync: mktmp, writeFileSync: wf, chmodSync: cs } = await import('node:fs')
  const shimDir = mktmp(join(tmpdir(), 'devdy-shim-'))
  const lookAlike = mktmp(join(tmpdir(), 'devdy-shim-other-'))
  for (const d of [shimDir, lookAlike]) {
    wf(join(d, 'git-credential-devdy'), '#!/bin/sh\nexit 0\n')
    cs(join(d, 'git-credential-devdy'), 0o755)
  }
  const seen2 = join(work, 'path2.txt')
  const fake2 = join(work, 'codex2')
  writeFileSync(fake2, `#!/bin/sh\nprintf '%s' "$PATH" > '${seen2}.tmp' && mv '${seen2}.tmp' '${seen2}'\nexit 0\n`)
  chmodSync(fake2, 0o755)
  await run(
    { DEVDY_CODEX_PATH: fake2, DEVDY_CODEX_EXTRA_PATH: '/managed/codex-path', PATH: `${shimDir}:${lookAlike}:/usr/bin:/bin`, DEVDY_SHIM_BIN_DIR: shimDir },
    () => existsSync(seen2),
  )
  const path2 = readFileSync(seen2, 'utf8')
  const parts2 = path2.split(':')
  const shimIdx = parts2.indexOf(shimDir)
  const extraIdx = parts2.indexOf('/managed/codex-path')
  assert.ok(shimIdx !== -1, `shim dir not found in PATH: ${path2}`)
  assert.ok(extraIdx !== -1, `codex extra path not found in PATH: ${path2}`)
  assert.equal(extraIdx, shimIdx + 1, `codex-path must follow the named shim dir directly: ${path2}`)
  assert.equal(path2, `${shimDir}:/managed/codex-path:${lookAlike}:/usr/bin:/bin`)
  console.log('ok   codex-path is placed right after the named shim dir in the app-server PATH')
}

console.log('\nall 3 passed')
