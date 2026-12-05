/**
 * "Fetch Issue / PR" takes a URL and nothing else: the URL is the only input
 * that states all three things a fetch needs — which repo, issue vs PR, and the
 * number. A bare number is ambiguous on both the repo and the kind (GitHub
 * shares one number space between issues and PRs), so it is rejected rather
 * than guessed at. Shared by the desktop RunView and the Remote Control web
 * client (whose Host parses the same way, `remote/run_fetch.rs`).
 */

/** What a pasted URL resolved to. `slug` is the repo it points at — `owner/repo`
 * for GitHub, the full project path for GitLab. */
export interface ParsedRef {
  number: number
  kind: 'issue' | 'pr'
  slug: string
}

/** Parse an issue/PR/MR URL. Anything else — including a bare number — is null. */
export function parseIssueOrPrUrl(input: string): ParsedRef | null {
  const val = input.trim()

  // GitLab puts the ref under a `/-/` separator, and the project path may have
  // any number of subgroup segments: host/group/sub/project/-/merge_requests/42
  const gitlab = val.match(/^(?:https?:\/\/)?[^/\s]+\/(.+?)\/-\/(merge_requests|issues)\/(\d+)/i)
  if (gitlab) {
    return {
      number: parseInt(gitlab[3]),
      kind: gitlab[2].toLowerCase() === 'merge_requests' ? 'pr' : 'issue',
      slug: gitlab[1],
    }
  }

  // GitHub (and GHE — the host is ignored): host/owner/repo/pull/123
  const github = val.match(/^(?:https?:\/\/)?[^/\s]+\/([^/\s]+\/[^/\s]+)\/(pull|issues)\/(\d+)/i)
  if (github) {
    return {
      number: parseInt(github[3]),
      kind: github[2].toLowerCase() === 'pull' ? 'pr' : 'issue',
      slug: github[1],
    }
  }

  return null
}

/** The provider coordinates of a repo, as the desktop store and the web's
 * `fetch_repos` frame carry them. */
export interface RepoCoords {
  provider?: string | null
  github_owner?: string | null
  github_repo?: string | null
  gitlab_project_path?: string | null
}

/** The repo slug as the pasted URL would spell it, for matching. */
export function repoSlug(r: RepoCoords): string | null {
  if (r.provider === 'gitlab') return r.gitlab_project_path ?? null
  if (r.github_owner && r.github_repo) return `${r.github_owner}/${r.github_repo}`
  return null
}

/** The repo `slug` names among `repos` (case-insensitive), by a slug getter. */
export function findRepoBySlug<R>(repos: readonly R[], slug: string, slugOf: (r: R) => string | null): R | null {
  const want = slug.toLowerCase()
  return repos.find((r) => slugOf(r)?.toLowerCase() === want) ?? null
}

/** The codes a refused Remote Control fetch (`run_fetch`) acks with that have
 * their own message: provider failures (`fetch_*`, classified on the Host from
 * the GitHub / GitLab answer — never its text) and a missing account. */
export const FETCH_ERROR_CODES = [
  'no_account',
  'fetch_not_found',
  'fetch_auth',
  'fetch_forbidden',
  'fetch_rate_limited',
  'fetch_network',
  'fetch_failed',
] as const

/** The i18n key of a fetch refusal's message, or null for any other code. */
export function fetchErrorKey(code: string): string | null {
  return (FETCH_ERROR_CODES as readonly string[]).includes(code) ? `remoteRun.fetchError.${code}` : null
}
