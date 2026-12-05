/**
 * "Fetch Issue / PR" of the web RunPane's History header, as the desktop
 * RunView's: the panel takes a pasted URL, echoes what it names (kind, number,
 * the project repo it resolves to — repos from `run_fetch_repos`), asks for the
 * linked issue when a PR names none, and opens the created run. The Host parses
 * the link and resolves the repo again itself (`run_fetch`), with the project's
 * own GitHub / GitLab account; only error codes come back.
 */
import { ref, watch, type Ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { fetchErrorKey, findRepoBySlug, parseIssueOrPrUrl } from '@/lib/issueRefUrl'
import type { FetchRepo } from '../protocol'
import type { ControllerSession } from '../session'
import { RunMenuError, type RunMenuApi } from './runMenu'

export interface RunFetchOptions {
  projectId: Readonly<Ref<string | null>>
  /** Open the created run. */
  open: (runId: string) => void
}

function newMsgId(): string {
  return typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID()
    : `fetch-${Date.now()}-${Math.random().toString(36).slice(2)}`
}

export function useRunFetch(session: Pick<ControllerSession, 'friendlyNotice'>, api: RunMenuApi, opts: RunFetchOptions) {
  const { t } = useI18n()

  const fetchOpen = ref(false)
  const repos = ref<FetchRepo[]>([])
  /** The repos were listed for the project on screen (until then no "no repos" warning). */
  const reposLoaded = ref(false)
  const refInput = ref('')
  const detectedRef = ref<{ kind: 'issue' | 'pr'; number: number; repoId: string; repoName: string } | null>(null)
  const fetching = ref(false)
  const fetchError = ref<string | null>(null)
  const needsLinkedIssue = ref(false)
  const linkedIssueInput = ref('')
  // One id per request the user means: a retry after a lost / late ack gets
  // the same run back from the Host instead of a second one.
  let msgId: string | null = null

  async function loadRepos(): Promise<void> {
    const pid = opts.projectId.value
    if (!pid) return
    try {
      const list = await api.fetchRepos(pid)
      if (opts.projectId.value !== pid) return
      repos.value = list
      reposLoaded.value = true
      // A URL typed before the list came: resolve it now.
      if (refInput.value.trim()) handleRefInput(refInput.value)
    } catch {
      /* the fetch itself still resolves the repo on the Host */
    }
  }

  function open(): void {
    fetchOpen.value = true
    void loadRepos()
  }

  // Another linked issue is another request.
  watch(linkedIssueInput, () => {
    msgId = null
  })

  watch(opts.projectId, () => {
    repos.value = []
    reposLoaded.value = false
    fetchOpen.value = false
  })

  function handleRefInput(val: string): void {
    refInput.value = val
    msgId = null
    needsLinkedIssue.value = false
    linkedIssueInput.value = ''
    fetchError.value = null
    detectedRef.value = null
    if (!val.trim()) return

    // Stay quiet while a URL is still half-typed — `handleFetch` reports the
    // "not a URL" case on submit. An unmapped repo, by contrast, comes from a
    // fully parsed URL, so it is safe to flag live.
    const parsed = parseIssueOrPrUrl(val)
    if (!parsed || !reposLoaded.value) return
    const match = findRepoBySlug(repos.value, parsed.slug, (r) => r.slug)
    if (!match) {
      fetchError.value = t('run.repoNotInProject', { slug: parsed.slug })
      return
    }
    detectedRef.value = { kind: parsed.kind, number: parsed.number, repoId: match.id, repoName: match.name }
  }

  async function handleFetch(linkedIssueOverride?: number): Promise<void> {
    const pid = opts.projectId.value
    const parsed = parseIssueOrPrUrl(refInput.value)
    if (!pid || !parsed || !detectedRef.value) {
      // fetchError may already name the unmapped repo — don't overwrite that.
      if (!fetchError.value) fetchError.value = t('run.refMustBeUrl')
      return
    }
    if (fetching.value) return
    fetchError.value = null
    fetching.value = true
    msgId ??= newMsgId()
    try {
      const runId = await api.fetchRef(pid, refInput.value, msgId, parsed.kind === 'pr' ? linkedIssueOverride : null)
      msgId = null
      needsLinkedIssue.value = false
      linkedIssueInput.value = ''
      refInput.value = ''
      detectedRef.value = null
      fetchOpen.value = false
      if (runId) opts.open(runId)
    } catch (e) {
      const reason = e instanceof RunMenuError ? e.reason : String(e)
      // Refused outright: the next try is a new request.
      if (reason !== 'host_ack_timeout' && reason !== 'in_flight') msgId = null
      if (parsed.kind === 'pr' && reason === 'no_linked_issue') {
        needsLinkedIssue.value = true
        fetchError.value = t('run.prNoLinkedIssue')
      } else if (reason === 'not_a_url') {
        fetchError.value = t('run.refMustBeUrl')
      } else if (reason === 'repo_not_in_project') {
        fetchError.value = t('run.repoNotInProject', { slug: parsed.slug })
      } else {
        // A provider failure / missing account: its own message (the Host
        // sends a code, never GitHub's or GitLab's text).
        const key = fetchErrorKey(reason)
        fetchError.value = key ? t(key) : session.friendlyNotice(reason)
      }
    } finally {
      fetching.value = false
    }
  }

  async function handleSubmitLinkedIssue(): Promise<void> {
    const n = parseInt(linkedIssueInput.value.trim())
    if (isNaN(n) || n <= 0) {
      fetchError.value = t('run.enterValidIssueNumber')
      return
    }
    await handleFetch(n)
  }

  return {
    fetchOpen,
    repos,
    reposLoaded,
    refInput,
    detectedRef,
    fetching,
    fetchError,
    needsLinkedIssue,
    linkedIssueInput,
    open,
    handleRefInput,
    handleFetch,
    handleSubmitLinkedIssue,
  }
}
