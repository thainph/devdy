import { defineStore } from 'pinia'
import { invoke } from '@/lib/tauri'
import { computed, ref } from 'vue'
import { listen } from '@tauri-apps/api/event'
import { PR_GROUP_BY_OPTIONS, type PrGroupBy } from '@/lib/prInboxGrouping'
import { makeBotPredicate, normalizeLogin, sanitizeBotLogins, sanitizeFilters, emptyFilters, type PrFilters } from '@/lib/prInboxFilters'

/** A PR awaiting the user's review — mirrors the Rust `PrInboxItem`. */
export interface PrInboxItem {
  /** Wire key `owner/repo#number` (lowercased). Set by the web source adapter;
   * absent on items from the desktop Pinia store. Use in preference to
   * rebuilding the key from owner/repo/number for backend round-trips. */
  key?: string
  account_id: string
  account_label: string
  owner: string
  repo: string
  number: number
  title: string
  html_url: string
  author_login: string
  author_avatar_url: string | null
  /** GitHub reports the author as a Bot, or the login ends with `[bot]`. */
  author_is_bot: boolean
  draft: boolean
  labels: string[]
  updated_at: string
  mapped: boolean
  project_id: string | null
  repo_id: string | null
  project_name: string | null
  existing_run_id: string | null
  existing_run_status: string | null
  /** All of the user's accounts asked to review this PR (first = `account_id`,
   * the account the Review action runs as). */
  reviewer_accounts: PrInboxReviewerAccount[]
  /** Other pending reviewers (users / teams), excluding the user's accounts.
   * Best-effort — empty when the backend's GraphQL lookup failed. */
  requested_reviewers: PrRequestedReviewer[]
  /** New commits were pushed after the linked review run fetched the PR. */
  updated_since_review: boolean
  // Size / CI / review facts (GraphQL, best-effort — null when unknown; absent
  // in caches from older versions).
  created_at?: string | null
  additions?: number | null
  deletions?: number | null
  changed_files?: number | null
  /** `APPROVED` / `CHANGES_REQUESTED` / `REVIEW_REQUIRED`. */
  review_decision?: string | null
  /** Head commit's check rollup: `SUCCESS` / `FAILURE` / `ERROR` / `PENDING` / `EXPECTED`. */
  ci_state?: string | null
  /** Latest time one of the user's accounts was asked to review. */
  review_requested_at?: string | null
  /** `requested_reviewers` is the real list (the GraphQL lookup answered);
   * false / absent = unknown, an empty list then says nothing. */
  reviewers_known?: boolean
  /** Label of another of the user's accounts that already reviewed the PR
   * since the request still pending on this one — hidden by default
   * (`hideReviewedElsewhere`). */
  reviewed_elsewhere_by?: string | null
}

/** Mirrors the Rust `PrInboxReviewerAccount`. */
export interface PrInboxReviewerAccount {
  account_id: string
  account_label: string
}

/** Mirrors the Rust `PrRequestedReviewer`. */
export interface PrRequestedReviewer {
  login_or_slug: string
  kind: 'user' | 'team'
  avatar_url: string | null
}

/** Card layout: the full card, or one compact row per PR. */
export type PrInboxDensity = 'comfortable' | 'compact'

/** An account whose review-request fetch failed — mirrors the Rust
 * `PrInboxAccountError`. Surfaced as a warning so a transiently-missing PR
 * reads as "try again" instead of "no PRs". */
export interface PrInboxAccountError {
  account_id: string
  account_label: string
  message: string
}

/** Aggregated inbox result — mirrors the Rust `PrInboxResult`. */
export interface PrInboxResult {
  items: PrInboxItem[]
  errors: PrInboxAccountError[]
}

/** The backend's last fetched inbox — mirrors the Rust `CachedPrInbox`. */
export interface CachedPrInbox extends PrInboxResult {
  fetched_at: string
}

/** Broadcast by the backend after every inbox fetch (pr_inbox::UPDATED_EVENT). */
const PR_INBOX_UPDATED = 'pr-inbox-updated'
/** A cached inbox older than this is re-fetched behind the shown list. */
const CACHE_FRESH_MS = 60_000
/** Choices for the background check interval, in minutes (0 = off). */
export const PR_POLL_MINUTES_OPTIONS = [0, 2, 5, 15, 30] as const

/** Stable key for a PR across accounts (owner/repo#number). */
export function prKey(item: Pick<PrInboxItem, 'owner' | 'repo' | 'number'>): string {
  return `${item.owner}/${item.repo}#${item.number}`
}

// Inbox view preferences — lasting reading choices, persisted like uiLayout's.
const GROUP_BY_KEY = 'devdy.prInbox.groupBy'
const HIDE_BOTS_KEY = 'devdy.prInbox.hideBots'
const HIDE_REVIEWED_ELSEWHERE_KEY = 'devdy.prInbox.hideReviewedElsewhere'
const COLLAPSED_KEY = 'devdy.prInbox.collapsedGroups'
const FILTERS_KEY = 'devdy.prInbox.filters'
const DENSITY_KEY = 'devdy.prInbox.density'
const BOT_LOGINS_KEY = 'devdy.prInbox.botLogins'

/** Read + JSON-parse a stored value, or undefined when missing/corrupt. */
function readJson(key: string): unknown {
  try {
    const raw = localStorage.getItem(key)
    return raw == null ? undefined : JSON.parse(raw)
  } catch {
    return undefined
  }
}

function writeStorage(key: string, value: string) {
  try {
    localStorage.setItem(key, value)
  } catch {
    /* storage unavailable — keep the in-memory choice */
  }
}

function loadDensity(): PrInboxDensity {
  try {
    if (localStorage.getItem(DENSITY_KEY) === 'compact') return 'compact'
  } catch {
    /* storage unavailable — fall through to the default */
  }
  return 'comfortable'
}

function loadGroupBy(): PrGroupBy {
  try {
    const v = localStorage.getItem(GROUP_BY_KEY)
    if (v && (PR_GROUP_BY_OPTIONS as readonly string[]).includes(v)) return v as PrGroupBy
  } catch {
    /* storage unavailable — fall through to the default */
  }
  return 'project'
}

/** A "hide" switch stored as '0' / '1'; anything else → default on. */
function loadHideFlag(key: string): boolean {
  try {
    if (localStorage.getItem(key) === '0') return false
  } catch {
    /* storage unavailable — fall through to the default */
  }
  return true
}

function loadHideBots(): boolean {
  return loadHideFlag(HIDE_BOTS_KEY)
}

function loadHideReviewedElsewhere(): boolean {
  return loadHideFlag(HIDE_REVIEWED_ELSEWHERE_KEY)
}

/** Already reviewed with another of the user's accounts (see `reviewed_elsewhere_by`). */
export function isReviewedElsewhere(item: PrInboxItem): boolean {
  return !!item.reviewed_elsewhere_by
}

/** Explicit per-group collapsed overrides (group key → collapsed). Groups not
 * listed fall back to their default (see `isGroupCollapsedByDefault`). */
function loadCollapsed(): Record<string, boolean> {
  try {
    const parsed: unknown = JSON.parse(localStorage.getItem(COLLAPSED_KEY) ?? '{}')
    if (parsed && typeof parsed === 'object' && Object.getPrototypeOf(parsed) === Object.prototype) {
      // Keep only well-formed entries so a hand-edited / stale value can't
      // leak non-boolean collapse states into the view.
      const out: Record<string, boolean> = {}
      for (const [key, value] of Object.entries(parsed)) {
        if (typeof value === 'boolean') out[key] = value
      }
      return out
    }
  } catch {
    /* corrupt or unavailable — start fresh */
  }
  return {}
}

/** The two configurable PR review prompts: first review, and "Re-review". */
export type PrPromptKind = 'review' | 'rereview'

export const usePrInboxStore = defineStore('prInbox', () => {
  const items = ref<PrInboxItem[]>([])
  const loading = ref(false)
  const error = ref<string | null>(null)
  // Per-account fetch failures (partial success): the inbox still shows the PRs
  // it did load, but warns that some accounts failed so a missing PR doesn't
  // read as "no PRs".
  const warnings = ref<PrInboxAccountError[]>([])
  const lastRefreshedAt = ref<string | null>(null)
  // Epoch ms of the last refresh ATTEMPT (success or not) — what throttles
  // automatic refreshes, so a failing one (rate limit, network, bad PAT)
  // doesn't re-fire every search on each trigger.
  const lastAttemptAt = ref(0)
  // Keys of PRs currently being turned into a review run (button disabled state).
  const reviewingKeys = ref<Set<string>>(new Set())
  const groupBy = ref<PrGroupBy>(loadGroupBy())
  const hideBots = ref(loadHideBots())
  const hideReviewedElsewhere = ref(loadHideReviewedElsewhere())
  const collapsedGroups = ref<Record<string, boolean>>(loadCollapsed())
  // Values are validated on load; ones no longer present in the inbox are
  // ignored at filter time (prInboxFilters.effectiveFilters), not deleted.
  const filters = ref<PrFilters>(sanitizeFilters(readJson(FILTERS_KEY)))
  const density = ref<PrInboxDensity>(loadDensity())
  // Extra logins the user treats as bots, on top of GitHub's own bot flag.
  const botLogins = ref<string[]>(sanitizeBotLogins(readJson(BOT_LOGINS_KEY)))

  // Background check interval (pr_inbox poller), in minutes; 0 = off.
  const pollMinutes = ref<number | null>(null)

  /** The inbox minus PRs already reviewed with another account, when hidden. */
  const shownItems = computed(() =>
    hideReviewedElsewhere.value ? items.value.filter(i => !isReviewedElsewhere(i)) : items.value,
  )

  /** PRs waiting for review (sidebar badge) — the list as the inbox shows it,
   * so hidden bot PRs and ones reviewed with another account don't count. */
  const pendingCount = computed(() => {
    if (!hideBots.value) return shownItems.value.length
    const isBot = makeBotPredicate(botLogins.value)
    return shownItems.value.filter(i => !isBot(i)).length
  })

  function apply(inbox: CachedPrInbox) {
    items.value = inbox.items
    warnings.value = inbox.errors
    error.value = null
    lastRefreshedAt.value = inbox.fetched_at
  }

  // Every fetch — the poller's or another window's — lands here too.
  let listening = false
  async function listenUpdates() {
    if (listening) return
    listening = true
    try {
      await listen<CachedPrInbox>(PR_INBOX_UPDATED, (e) => apply(e.payload))
    } catch {
      /* outside the Tauri shell */
    }
  }

  /** Show the backend's cached inbox at once, then re-fetch behind it when
   * there is none or it is older than a minute. */
  async function load() {
    void listenUpdates()
    if (items.value.length === 0) {
      // Skeleton, not "no PRs", while the cache is read.
      loading.value = true
      try {
        const cached = await invoke<CachedPrInbox | null>('get_cached_pr_inbox')
        if (cached) apply(cached)
      } catch {
        /* no cache — the refresh below fills the list */
      } finally {
        loading.value = false
      }
    }
    const fetchedAt = lastRefreshedAt.value ? Date.parse(lastRefreshedAt.value) : 0
    if (Date.now() - fetchedAt > CACHE_FRESH_MS) await refresh()
  }

  /** Badge only: follow the backend cache without fetching. The inbox lives in
   * its own window, so its bot preferences reach this one via `storage`. */
  let watchingStorage = false
  async function watchCache() {
    void listenUpdates()
    if (!watchingStorage) {
      watchingStorage = true
      window.addEventListener('storage', (e) => {
        if (e.key === HIDE_BOTS_KEY) hideBots.value = loadHideBots()
        else if (e.key === HIDE_REVIEWED_ELSEWHERE_KEY) hideReviewedElsewhere.value = loadHideReviewedElsewhere()
        else if (e.key === BOT_LOGINS_KEY) botLogins.value = sanitizeBotLogins(readJson(BOT_LOGINS_KEY))
      })
    }
    try {
      const cached = await invoke<CachedPrInbox | null>('get_cached_pr_inbox')
      if (cached && !lastRefreshedAt.value) apply(cached)
    } catch {
      /* the first poll will broadcast */
    }
  }

  async function loadPollMinutes() {
    try {
      pollMinutes.value = await invoke<number>('get_pr_inbox_poll_minutes')
    } catch {
      /* keep unknown — the control shows no selection */
    }
  }

  async function setPollMinutes(minutes: number) {
    const prev = pollMinutes.value
    pollMinutes.value = minutes
    try {
      await invoke('set_pr_inbox_poll_minutes', { minutes })
    } catch (e) {
      pollMinutes.value = prev
      throw e
    }
  }

  /** Follow-up prompt for "Re-review" (the saved one, else the default). */
  async function loadReReviewPrompt(): Promise<string> {
    return invoke<string>('get_pr_inbox_rereview_prompt')
  }

  /** The editor's view of a review prompt: linked saved prompt id (if any) + custom text (else the default). */
  async function loadPromptConfig(kind: PrPromptKind): Promise<{ saved_prompt_id: string | null; prompt: string }> {
    return invoke('get_pr_inbox_prompt_config', { kind })
  }

  /** Save a review prompt's custom text; blank restores the default. */
  async function savePrompt(kind: PrPromptKind, prompt: string): Promise<void> {
    await invoke('set_pr_inbox_prompt', { kind, prompt })
  }

  /** Use a Settings → Prompt Templates entry; null goes back to the custom text. */
  async function savePromptId(kind: PrPromptKind, savedPromptId: string | null): Promise<void> {
    await invoke('set_pr_inbox_prompt_id', { kind, savedPromptId })
  }

  async function refresh() {
    loading.value = true
    lastAttemptAt.value = Date.now()
    error.value = null
    try {
      const result = await invoke<PrInboxResult>('list_review_requested_prs')
      items.value = result.items
      warnings.value = result.errors
      lastRefreshedAt.value = new Date().toISOString()
    } catch (e) {
      error.value = String(e)
    } finally {
      loading.value = false
    }
  }

  function setReviewing(key: string, on: boolean) {
    const next = new Set(reviewingKeys.value)
    if (on) next.add(key)
    else next.delete(key)
    reviewingKeys.value = next
  }

  /** Attach a just-created review run to its PR so the button reflects the
   * linked session immediately, without waiting for a refresh. */
  function linkRun(key: string, runId: string, status: string) {
    const item = items.value.find(i => prKey(i) === key)
    if (item) {
      item.existing_run_id = runId
      item.existing_run_status = status
      item.updated_since_review = false
    }
  }

  function setGroupBy(value: PrGroupBy) {
    groupBy.value = value
    try {
      localStorage.setItem(GROUP_BY_KEY, value)
    } catch {
      /* storage unavailable — keep the in-memory choice */
    }
  }

  function setHideReviewedElsewhere(value: boolean) {
    hideReviewedElsewhere.value = value
    try {
      localStorage.setItem(HIDE_REVIEWED_ELSEWHERE_KEY, value ? '1' : '0')
    } catch {
      /* storage unavailable — keep the in-memory choice */
    }
  }

  function setHideBots(value: boolean) {
    hideBots.value = value
    try {
      localStorage.setItem(HIDE_BOTS_KEY, value ? '1' : '0')
    } catch {
      /* storage unavailable — keep the in-memory choice */
    }
  }

  function setGroupCollapsed(key: string, collapsed: boolean) {
    collapsedGroups.value = { ...collapsedGroups.value, [key]: collapsed }
    try {
      localStorage.setItem(COLLAPSED_KEY, JSON.stringify(collapsedGroups.value))
    } catch {
      /* storage unavailable — keep the in-memory choice */
    }
  }

  function setFilters(next: PrFilters) {
    filters.value = sanitizeFilters(next)
    writeStorage(FILTERS_KEY, JSON.stringify(filters.value))
  }

  function clearFilters() {
    setFilters(emptyFilters())
  }

  function setDensity(value: PrInboxDensity) {
    density.value = value
    writeStorage(DENSITY_KEY, value)
  }

  function setBotLogins(logins: string[]) {
    botLogins.value = sanitizeBotLogins(logins)
    writeStorage(BOT_LOGINS_KEY, JSON.stringify(botLogins.value))
  }

  function addBotLogin(login: string) {
    setBotLogins([...botLogins.value, login])
  }

  function removeBotLogin(login: string) {
    const n = normalizeLogin(login)
    setBotLogins(botLogins.value.filter(l => l !== n))
  }

  return {
    items, loading, error, warnings, lastRefreshedAt, lastAttemptAt, reviewingKeys,
    groupBy, hideBots, hideReviewedElsewhere, shownItems, collapsedGroups, filters, density, botLogins,
    pollMinutes, pendingCount,
    load, watchCache, refresh, loadPollMinutes, setPollMinutes, loadReReviewPrompt, loadPromptConfig, savePrompt, savePromptId, setReviewing, linkRun, setGroupBy, setHideBots, setHideReviewedElsewhere, setGroupCollapsed,
    setFilters, clearFilters, setDensity, setBotLogins, addBotLogin, removeBotLogin,
  }
})
