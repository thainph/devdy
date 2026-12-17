import { defineStore } from 'pinia'
import { invoke } from '@/lib/tauri'
import { computed, ref } from 'vue'
import { listen } from '@tauri-apps/api/event'
import { markSeen as withSeen, mergeSeen, sanitizeSeen, seenStorage, type CachedMyPrs, type MyPrItem, type MyPrsSeen } from '@/lib/myPrs'

/** Broadcast by the backend after every fetch of the user's own PRs. */
const MY_PRS_UPDATED = 'my-prs-updated'
/** A cached list older than this is re-fetched behind the shown one. */
const CACHE_FRESH_MS = 60_000

const SEEN_KEY = 'devdy.prInbox.mySeen'
const SHOW_DRAFTS_KEY = 'devdy.prInbox.myShowDrafts'
const SHOW_BOTS_KEY = 'devdy.prInbox.myShowBots'

function loadFlag(key: string, fallback: boolean): boolean {
  try {
    const v = localStorage.getItem(key)
    return v === null ? fallback : v === '1'
  } catch {
    return fallback
  }
}

function saveFlag(key: string, value: boolean) {
  try {
    localStorage.setItem(key, value ? '1' : '0')
  } catch {
    /* storage unavailable — keep the in-memory choice */
  }
}

/** The user's own open PRs (PR Inbox, "My PRs"). Row density is the prInbox store's. */
export const useMyPrsStore = defineStore('myPrs', () => {
  const items = ref<MyPrItem[]>([])
  const errors = ref<CachedMyPrs['errors']>([])
  const fetchedAt = ref<string | null>(null)
  const error = ref<string | null>(null)
  /** The first load finished: a fresh cache, or a refresh that worked or failed. */
  const loaded = ref(false)
  const readingCache = ref(false)
  const refreshing = ref(false)
  const loading = computed(() => readingCache.value || refreshing.value)

  const storage = seenStorage(SEEN_KEY, () => localStorage)
  const seen = ref<MyPrsSeen>(storage.load(new Date().toISOString()))
  const showDrafts = ref(loadFlag(SHOW_DRAFTS_KEY, true))
  const showBots = ref(loadFlag(SHOW_BOTS_KEY, false))

  /** Key of the PR whose details are open. */
  const expandedKey = ref<string | null>(null)

  window.addEventListener('storage', (e) => {
    if (e.key !== SEEN_KEY || !e.newValue) return
    try {
      seen.value = mergeSeen(seen.value, sanitizeSeen(JSON.parse(e.newValue), seen.value.since))
    } catch {
      /* not ours — keep what this window knows */
    }
  })

  function apply(cached: CachedMyPrs) {
    items.value = cached.items
    errors.value = cached.errors
    fetchedAt.value = cached.fetched_at
    error.value = null
  }

  let listening = false
  async function listenUpdates() {
    if (listening) return
    listening = true
    try {
      await listen<CachedMyPrs>(MY_PRS_UPDATED, e => apply(e.payload))
    } catch {
      /* outside the Tauri shell */
    }
  }

  async function load() {
    void listenUpdates()
    if (items.value.length === 0) {
      readingCache.value = true
      try {
        const cached = await invoke<CachedMyPrs | null>('get_cached_my_prs')
        if (cached) apply(cached)
      } catch {
        /* no cache — the refresh below fills the list */
      } finally {
        readingCache.value = false
      }
    }
    const at = fetchedAt.value ? Date.parse(fetchedAt.value) : 0
    if (Date.now() - at > CACHE_FRESH_MS) await refresh()
    loaded.value = true
  }

  async function fetchList() {
    refreshing.value = true
    try {
      apply(await invoke<CachedMyPrs>('refresh_my_prs'))
    } catch (e) {
      error.value = String(e)
    } finally {
      refreshing.value = false
    }
  }

  // Callers share a running refresh, so `load` never finishes ahead of it.
  let running: Promise<void> | null = null
  function refresh(): Promise<void> {
    running ??= fetchList().finally(() => { running = null })
    return running
  }

  function markSeen(key: string) {
    const item = items.value.find(i => i.key === key)
    if (!item) return
    // With a failed account the list may be missing PRs: keep their marks.
    const all = errors.value.length > 0 ? undefined : items.value
    seen.value = storage.update(seen.value, s => withSeen(s, item, all))
  }

  /** Open or close a PR's details; opening them marks its responses as seen. */
  function toggle(key: string) {
    expandedKey.value = expandedKey.value === key ? null : key
    if (expandedKey.value) markSeen(key)
  }

  function setShowDrafts(value: boolean) {
    showDrafts.value = value
    saveFlag(SHOW_DRAFTS_KEY, value)
  }

  function setShowBots(value: boolean) {
    showBots.value = value
    saveFlag(SHOW_BOTS_KEY, value)
  }

  return {
    items, errors, error, loaded, loading, seen, showDrafts, showBots, expandedKey,
    load, refresh, markSeen, toggle, setShowDrafts, setShowBots,
  }
})
