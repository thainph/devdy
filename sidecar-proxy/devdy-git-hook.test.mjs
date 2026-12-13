// Tests for the per-run AI-trace git hooks, against real git repos wired the way
// a run wires them (config-based hooks via GIT_CONFIG_*).
// Run with: node --test sidecar-proxy/devdy-git-hook.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { parsePushRefs, pushRange, findTracedCommits, commitMsg, prePush } from './devdy-git-hook.mjs'

const HOOK = path.join(path.dirname(fileURLToPath(import.meta.url)), 'devdy-git-hook')
const TRAILER = 'Co-Authored-By: Claude <noreply@anthropic.com>'

function hookEnv() {
  const q = `'${HOOK.replace(/'/g, "'\\''")}'`
  const entries = [
    ['hook.devdy-ai-trace-msg.event', 'commit-msg'],
    ['hook.devdy-ai-trace-msg.command', `${q} commit-msg`],
    ['hook.devdy-ai-trace-push.event', 'pre-push'],
    ['hook.devdy-ai-trace-push.command', `${q} pre-push`],
    ['user.name', 'Dev'],
    ['user.email', 'dev@example.com'],
    ['init.defaultBranch', 'main'],
  ]
  const env = { ...process.env, GIT_CONFIG_COUNT: String(entries.length), GIT_CONFIG_NOSYSTEM: '1', DEVDY_NODE_BIN: process.execPath }
  entries.forEach(([k, v], i) => {
    env[`GIT_CONFIG_KEY_${i}`] = k
    env[`GIT_CONFIG_VALUE_${i}`] = v
  })
  return env
}

function repo() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'devdy-hook-'))
  const env = hookEnv()
  const git = (cwd, ...args) => spawnSync('git', args, { cwd, env, encoding: 'utf8' })
  git(root, 'init', '-q', '--bare', 'remote.git')
  git(root, 'init', '-q', 'work')
  const work = path.join(root, 'work')
  git(work, 'remote', 'add', 'origin', path.join(root, 'remote.git'))
  return { root, work, git: (...args) => git(work, ...args) }
}

// The hook logic driven directly (any git version): `git` bound to the work tree.
const gitIn = (cwd) => (args) => {
  const r = spawnSync('git', args, { cwd, encoding: 'utf8' })
  if (r.status !== 0) throw new Error(r.stderr)
  return r.stdout
}
const sink = () => {
  const s = { out: '', write: (t) => (s.out += t) }
  return s
}

// Config-based hooks need git ≥ 2.54; older gits ignore the keys.
const gitVersion = spawnSync('git', ['--version'], { encoding: 'utf8' }).stdout.match(/(\d+)\.(\d+)/)
const hasConfigHooks = gitVersion && (+gitVersion[1] > 2 || (+gitVersion[1] === 2 && +gitVersion[2] >= 54))

test('commit-msg strips AI traces from the message', { skip: !hasConfigHooks }, () => {
  const { root, git } = repo()
  const r = git('commit', '-q', '--allow-empty', '-m', `Fix resume\n\nBody.\n\n${TRAILER}`)
  assert.equal(r.status, 0, r.stderr)
  assert.match(r.stderr, /removed AI trace line/)
  assert.equal(git('log', '-1', '--format=%B').stdout.trim(), 'Fix resume\n\nBody.')
  fs.rmSync(root, { recursive: true, force: true })
})

test('commit-msg leaves clean messages alone', { skip: !hasConfigHooks }, () => {
  const { root, git } = repo()
  const r = git('commit', '-q', '--allow-empty', '-m', 'Fix the Claude sidecar\n\nSigned-off-by: Dev <dev@example.com>')
  assert.equal(r.status, 0, r.stderr)
  assert.equal(r.stderr, '')
  assert.equal(git('log', '-1', '--format=%B').stdout.trim(), 'Fix the Claude sidecar\n\nSigned-off-by: Dev <dev@example.com>')
  fs.rmSync(root, { recursive: true, force: true })
})

test('pre-push blocks commits that skipped commit-msg, allows clean ones', { skip: !hasConfigHooks }, () => {
  const { root, git } = repo()
  git('commit', '-q', '--allow-empty', '-m', 'Base')
  assert.equal(git('push', '-q', 'origin', 'main').status, 0)
  // --no-verify skips commit-msg; the trailer stays in the commit.
  git('commit', '-q', '--no-verify', '--allow-empty', '-m', `Feature\n\n${TRAILER}`)
  const blocked = git('push', '-q', 'origin', 'main')
  assert.notEqual(blocked.status, 0)
  assert.match(blocked.stderr, /push blocked — 1 unpublished commit\(s\) carry AI traces/)
  assert.match(blocked.stderr, /Co-Authored-By: Claude/)
  // Reworded → the push goes through.
  git('commit', '-q', '--amend', '--allow-empty', '-m', 'Feature')
  const ok = git('push', '-q', 'origin', 'main')
  assert.equal(ok.status, 0, ok.stderr)
  fs.rmSync(root, { recursive: true, force: true })
})

test('pre-push on a new branch ignores history already on a remote', { skip: !hasConfigHooks }, () => {
  const { root, git } = repo()
  // An old traced commit that is already published is not this push's problem.
  git('commit', '-q', '--no-verify', '--allow-empty', '-m', `Old\n\n${TRAILER}`)
  assert.equal(git('push', '-q', '--no-verify', 'origin', 'main').status, 0)
  git('checkout', '-q', '-b', 'feature')
  git('commit', '-q', '--allow-empty', '-m', 'New work')
  const r = git('push', '-q', 'origin', 'feature')
  assert.equal(r.status, 0, r.stderr)
  fs.rmSync(root, { recursive: true, force: true })
})

test('pre-push checks the author identity too', () => {
  const log = `abc123\x00Bot <noreply@anthropic.com>\x00Dev <dev@example.com>\x00Clean subject\n\x1e`
  const traced = findTracedCommits(
    [{ localRef: 'refs/heads/x', localSha: 'b'.repeat(40), remoteRef: 'refs/heads/x', remoteSha: 'a'.repeat(40) }],
    () => log,
  )
  assert.equal(traced.length, 1)
  assert.deepEqual(traced[0].hits, ['author Bot <noreply@anthropic.com>'])
})

test('commit-msg refuses a traced subject instead of promoting the body', { skip: !hasConfigHooks }, () => {
  const { root, git } = repo()
  const r = git('commit', '-q', '--allow-empty', '-m', 'Generated with Claude Code', '-m', 'body line')
  assert.notEqual(r.status, 0)
  assert.match(r.stderr, /subject line is an AI trace/)
  // Prose naming a tool is a normal subject.
  const ok = git('commit', '-q', '--allow-empty', '-m', 'Mirror sessions created by Codex in the watcher', '-m', 'body line')
  assert.equal(ok.status, 0, ok.stderr)
  assert.equal(git('log', '-1', '--format=%s').stdout.trim(), 'Mirror sessions created by Codex in the watcher')
  fs.rmSync(root, { recursive: true, force: true })
})

test('pre-push after merging an updated main ignores the published traced commits', { skip: !hasConfigHooks }, () => {
  const { root, git } = repo()
  git('commit', '-q', '--allow-empty', '-m', 'Base')
  assert.equal(git('push', '-q', 'origin', 'main').status, 0)
  git('checkout', '-q', '-b', 'feat')
  git('commit', '-q', '--allow-empty', '-m', 'Feature')
  assert.equal(git('push', '-q', 'origin', 'feat').status, 0)
  // Teammate work with a trailer lands on main (published with --no-verify).
  git('checkout', '-q', 'main')
  git('commit', '-q', '--no-verify', '--allow-empty', '-m', `Teammate work\n\n${TRAILER}`)
  assert.equal(git('push', '-q', '--no-verify', 'origin', 'main').status, 0)
  git('checkout', '-q', 'feat')
  git('merge', '-q', '--no-edit', 'main')
  const r = git('push', '-q', 'origin', 'feat')
  assert.equal(r.status, 0, r.stderr)
  fs.rmSync(root, { recursive: true, force: true })
})

test('hook logic without config hooks: strip, refuse subject, block unpublished only', () => {
  const { root, work, git } = repo()
  const file = path.join(root, 'MSG')
  fs.writeFileSync(file, `Fix\n\nBody\n\n${TRAILER}\n`)
  const err = sink()
  assert.equal(commitMsg(file, err), 0)
  assert.equal(fs.readFileSync(file, 'utf8'), 'Fix\n\nBody\n')
  fs.writeFileSync(file, '🤖 Generated with Claude Code\n\nBody\n')
  assert.equal(commitMsg(file, sink()), 1)

  git('commit', '-q', '--no-verify', '--allow-empty', '-m', `Published\n\n${TRAILER}`)
  assert.equal(git('push', '-q', '--no-verify', 'origin', 'main').status, 0)
  const base = git('rev-parse', 'HEAD').stdout.trim()
  git('commit', '-q', '--no-verify', '--allow-empty', '-m', 'Clean')
  const clean = git('rev-parse', 'HEAD').stdout.trim()
  const line = (sha, remote) => `refs/heads/main ${sha} refs/heads/main ${remote}\n`
  assert.equal(prePush(line(clean, base), gitIn(work), sink()), 0)
  git('commit', '-q', '--no-verify', '--allow-empty', '-m', `Traced\n\n${TRAILER}`)
  const traced = git('rev-parse', 'HEAD').stdout.trim()
  const out = sink()
  assert.equal(prePush(line(traced, base), gitIn(work), out), 1)
  assert.match(out.out, /1 unpublished commit/)
  // Remote sha unknown locally (force push over unfetched work) → still checks.
  assert.equal(prePush(line(traced, 'f'.repeat(40)), gitIn(work), sink()), 1)
  fs.rmSync(root, { recursive: true, force: true })
})

test('parsePushRefs / pushRange', () => {
  const zero = '0'.repeat(40)
  const refs = parsePushRefs(`refs/heads/a ${'b'.repeat(40)} refs/heads/a ${zero}\nrefs/heads/c ${zero} refs/heads/c ${'d'.repeat(40)}\n`)
  assert.equal(refs.length, 2)
  assert.deepEqual(pushRange(refs[0]), ['b'.repeat(40), '--not', '--remotes'])
  assert.equal(pushRange(refs[1]), null) // deletion
  assert.deepEqual(pushRange({ localSha: 'b', remoteSha: 'a' }), ['b', '--not', '--remotes', 'a'])
  assert.deepEqual(pushRange({ localSha: 'b', remoteSha: 'a' }, { remoteShaKnown: false }), ['b', '--not', '--remotes'])
})
