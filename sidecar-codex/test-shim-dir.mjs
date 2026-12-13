// The managed codex dirs (DEVDY_CODEX_EXTRA_PATH, e.g. its `rg`) go on the
// app-server PATH right behind the exact shim dir Rust names in
// DEVDY_SHIM_BIN_DIR — never behind some other dir that merely looks like one —
// and at the END of PATH when that entry is missing. The engine lease fds Rust
// lets the sidecar inherit (DEVDY_ENGINE_LEASE_FDS) reach the app-server.
import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'
import { chmodSync, closeSync, existsSync, mkdirSync, mkdtempSync, openSync, readFileSync, statSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import assert from 'node:assert/strict'

const here = dirname(fileURLToPath(import.meta.url))
const work = mkdtempSync(join(tmpdir(), 'devdy-codex-shim-'))

// Dirs that all look like a shim dir (they hold `git-credential-devdy`).
const shimA = join(work, 'a', 'sidecar-proxy')
const shimB = join(work, 'b', 'sidecar-proxy')
for (const d of [shimA, shimB, work]) {
  mkdirSync(d, { recursive: true })
  writeFileSync(join(d, 'git-credential-devdy'), '#!/bin/sh\n')
}

let n = 0
// Run the sidecar on a fake codex that records its PATH, env and fd 3 inode.
function run(env, extraStdio = []) {
  const out = join(work, `seen-${++n}.json`)
  const fake = join(work, `codex-${n}`)
  writeFileSync(fake, `#!/bin/sh
ino=$(stat -L -f %i /dev/fd/3 2>/dev/null || echo none)
printf '{"path":"%s","leaseVar":"%s","fd3":"%s"}' "$PATH" "\${DEVDY_ENGINE_LEASE_FDS-unset}" "$ino" > '${out}.tmp' && mv '${out}.tmp' '${out}'
exit 0
`)
  chmodSync(fake, 0o755)
  return new Promise((resolve, reject) => {
    const base = { ...process.env }
    for (const k of ['DEVDY_CODEX_PATH', 'DEVDY_CODEX_EXTRA_PATH', 'DEVDY_SHIM_BIN_DIR', 'DEVDY_ENGINE_LEASE_FDS',
      'DEVDY_RESUME_SESSION', 'DEVDY_CODEX_MCP']) delete base[k]
    const child = spawn(process.execPath, [join(here, 'index.mjs')], {
      cwd: work,
      stdio: ['pipe', 'pipe', 'inherit', ...extraStdio],
      env: { ...base, DEVDY_CODEX_PATH: fake, DEVDY_CODEX_EXTRA_PATH: '/managed/codex-path', ...env },
    })
    child.stdout.resume()
    const timer = setTimeout(() => { child.kill('SIGKILL'); reject(new Error('sidecar hung')) }, 15_000)
    const poll = setInterval(() => {
      if (existsSync(out)) { clearInterval(poll); child.stdin.end() }
    }, 20)
    child.on('exit', () => {
      clearTimeout(timer)
      clearInterval(poll)
      try { resolve(JSON.parse(readFileSync(out, 'utf8'))) } catch (e) { reject(e) }
    })
  })
}

// 1. Several marker dirs on PATH: the extra dirs follow the one Rust named.
{
  const { path } = await run({
    PATH: `${shimA}:${shimB}:/usr/bin:/bin`,
    DEVDY_SHIM_BIN_DIR: shimA,
  })
  assert.equal(path, `${shimA}:/managed/codex-path:${shimB}:/usr/bin:/bin`)
  console.log('ok   extra path goes right behind DEVDY_SHIM_BIN_DIR, not a look-alike')
}

// 2. Same PATH, no variable: the extra dirs go last (shadow nothing).
{
  const { path } = await run({ PATH: `${shimA}:${shimB}:/usr/bin:/bin` })
  assert.equal(path, `${shimA}:${shimB}:/usr/bin:/bin:/managed/codex-path`)
  console.log('ok   without DEVDY_SHIM_BIN_DIR the extra path is appended')
}

// 3. A relative entry that resolves to a marker dir (cwd) is not trusted either.
{
  const { path } = await run({ PATH: `.:/usr/bin:/bin` })
  assert.equal(path, `.:/usr/bin:/bin:/managed/codex-path`)
  console.log('ok   a relative look-alike entry does not move the extra path')
}

// 4. The variable names a dir that is not on PATH: appended.
{
  const { path } = await run({ PATH: `/usr/bin:/bin`, DEVDY_SHIM_BIN_DIR: shimB })
  assert.equal(path, `/usr/bin:/bin:/managed/codex-path`)
  console.log('ok   a DEVDY_SHIM_BIN_DIR missing from PATH appends')
}

// 5. Lease fds named in DEVDY_ENGINE_LEASE_FDS reach the app-server (as fd 3);
// the variable itself does not. A bogus / closed number is ignored.
{
  const leaseFile = join(work, 'lease.flock')
  writeFileSync(leaseFile, '')
  const fd = openSync(leaseFile, 'r')
  const seen = await run({ PATH: '/usr/bin:/bin', DEVDY_ENGINE_LEASE_FDS: '3,97,x' }, [fd])
  closeSync(fd)
  assert.equal(seen.fd3, String(statSync(leaseFile).ino))
  assert.equal(seen.leaseVar, 'unset')
  const none = await run({ PATH: '/usr/bin:/bin' })
  assert.notEqual(none.fd3, String(statSync(leaseFile).ino))
  console.log('ok   lease fds are handed on to codex app-server, the variable is not')
}

console.log('\nall 5 passed')
