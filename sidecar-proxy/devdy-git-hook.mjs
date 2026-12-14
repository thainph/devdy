// Devdy per-run git hooks: keep AI signatures out of commits.
//
// Wired as config-based hooks (`hook.<name>.event` / `hook.<name>.command`, via
// GIT_CONFIG_* for the run — see `wire_git_config` in commands/runs.rs), so they
// run IN ADDITION to the repo's own hooks (husky, lefthook …) instead of
// replacing them the way `core.hooksPath` would.
//
//   commit-msg <file>            strip AI-trace lines from the message in place
//   pre-push <remote> <url>      refuse to push commits that still carry one
//                                (amended / cherry-picked / rebased commits skip
//                                commit-msg); refs arrive on stdin

import fs from 'node:fs'
import { execFileSync } from 'node:child_process'
import { pathToFileURL } from 'node:url'
import { findAiTraces, stripAiTraces, excerpt } from './ai-trace.mjs'

const ZERO_SHA = /^0+$/

/**
 * commit-msg: rewrite the message file without trace lines. Fails the commit only
 * when the subject itself is a trace (removing it would promote the next line).
 */
export function commitMsg(file, stderr = process.stderr) {
  let text
  try {
    text = fs.readFileSync(file, 'utf8')
  } catch {
    return 0
  }
  const { text: cleaned, removed, subjectTrace } = stripAiTraces(text)
  if (subjectTrace) {
    stderr.write(
      `devdy: commit refused — the subject line is an AI trace: "${excerpt(subjectTrace)}". Write a subject that describes the change.\n`,
    )
    return 1
  }
  if (removed.length === 0) return 0
  fs.writeFileSync(file, cleaned)
  stderr.write(
    `devdy: removed AI trace line(s) from the commit message:\n${removed.map((l) => `  - ${excerpt(l)}`).join('\n')}\n`,
  )
  return 0
}

/**
 * Parse pre-push stdin: `<local ref> <local sha> <remote ref> <remote sha>` lines.
 * @param {string} input
 * @returns {{localRef: string, localSha: string, remoteRef: string, remoteSha: string}[]}
 */
export function parsePushRefs(input) {
  return input
    .split('\n')
    .map((l) => l.trim().split(/\s+/))
    .filter((p) => p.length === 4)
    .map(([localRef, localSha, remoteRef, remoteSha]) => ({ localRef, localSha, remoteRef, remoteSha }))
}

/**
 * The `git log` range a pushed ref adds: deletions add nothing; otherwise what no
 * remote has yet. Commits already published — on the remote branch being
 * updated, or anywhere else (a merged / rebased-onto `main`) — are not this
 * push's to fix and must never be rewritten. Any remote, not just this one:
 * `git push <url>` names none.
 * @returns {string[] | null}
 */
export function pushRange(ref, { remoteShaKnown = true } = {}) {
  if (ZERO_SHA.test(ref.localSha)) return null
  const not = ['--not', '--remotes']
  if (!ZERO_SHA.test(ref.remoteSha) && remoteShaKnown) not.push(ref.remoteSha)
  return [ref.localSha, ...not]
}

/**
 * Commits in the pushed ranges that carry an AI trace in their message or in
 * their author / committer identity.
 * @param {(args: string[]) => string} git runs git, returns stdout
 * @returns {{sha: string, subject: string, hits: string[]}[]}
 */
export function findTracedCommits(refs, git) {
  const out = []
  const seen = new Set()
  for (const ref of refs) {
    const range = pushRange(ref)
    if (!range) continue
    // NUL-separated fields, record separator \x1e between commits.
    const format = '--format=%H%x00%an <%ae>%x00%cn <%ce>%x00%B%x1e'
    let log
    try {
      log = git(['log', format, ...range])
    } catch {
      // The remote sha may be unknown locally (force push over unfetched work):
      // fall back to what no remote-tracking ref has.
      try {
        log = git(['log', format, ...pushRange(ref, { remoteShaKnown: false })])
      } catch {
        continue
      }
    }
    for (const rec of log.split('\x1e')) {
      const [sha, author, committer, body] = rec.replace(/^\n+/, '').split('\x00')
      if (!sha || seen.has(sha)) continue
      seen.add(sha)
      const hits = [
        ...findAiTraces(`Author: ${author}`).map(() => `author ${author}`),
        ...findAiTraces(`Committer: ${committer}`).map(() => `committer ${committer}`),
        ...findAiTraces(body || '').map((h) => h.line),
      ]
      if (hits.length) out.push({ sha, subject: (body || '').split('\n')[0], hits })
    }
  }
  return out
}

export function prePush(input, git, stderr = process.stderr) {
  const traced = findTracedCommits(parsePushRefs(input), git)
  if (traced.length === 0) return 0
  const lines = traced.slice(0, 10).map(
    (c) => `  ${c.sha.slice(0, 10)} ${excerpt(c.subject, 60)}\n${c.hits.slice(0, 3).map((h) => `      ${excerpt(h)}`).join('\n')}`,
  )
  const more = traced.length > 10 ? `\n  … and ${traced.length - 10} more` : ''
  stderr.write(
    `devdy: push blocked — ${traced.length} unpublished commit(s) carry AI traces:\n${lines.join('\n')}${more}\n` +
      `These commits are not on any remote yet. Reword only these (e.g. \`git commit --amend\` for the last ` +
      `one), then push again. Never rewrite commits that are already pushed.\n`,
  )
  return 1
}

function runGit(args) {
  return execFileSync('git', args, { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024, stdio: ['ignore', 'pipe', 'ignore'] })
}

export function main(argv) {
  const [event, ...rest] = argv
  if (event === 'commit-msg') return commitMsg(rest[0])
  if (event === 'pre-push') {
    let input = ''
    try {
      input = fs.readFileSync(0, 'utf8')
    } catch {
      // no refs → nothing to check
    }
    return prePush(input, runGit)
  }
  return 0
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  process.exit(main(process.argv.slice(2)))
}
