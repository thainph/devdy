// The History head's "Fetch issue / PR" form (a URL is the only input: it
// names the repo, the kind and the number) and the issue / PR content
// (input markdown) of the run on screen, shown in the Content column.
import { ref, type Ref } from 'vue'
import { useI18n } from 'vue-i18n'
import type { Repo } from '@/stores/projects'
import { useRunsStore, type RunRecord } from '@/stores/runs'
import { findRepoBySlug, parseIssueOrPrUrl, repoSlug } from '@/lib/issueRefUrl'

export function useRunIssueFetch(deps: {
  projectId: Readonly<Ref<string>>
  currentRunId: Ref<string | null>
  repos: Readonly<Ref<Repo[]>>
}) {
  const { projectId, currentRunId, repos } = deps
  const { t } = useI18n()
  const runsStore = useRunsStore()

  // Fetch takes a URL and nothing else: the URL is the only input that states all
  // three things a fetch needs — which repo, issue vs PR, and the number. A bare
  // number is ambiguous on both the repo and the kind (GitHub shares one number
  // space between issues and PRs), so it is rejected rather than guessed at.
  const refInput = ref('')
  const detectedRef = ref<
    { kind: 'issue' | 'pr'; number: number; repoId: string; repoName: string } | null
  >(null)
  const fetching = ref(false)
  // The fetch form lives in a panel opened from the History header's ⋯ menu, so
  // the run History gets the space. Closes on outside click, ✕ / Esc and after a
  // successful fetch.
  const fetchOpen = ref(false)

  const fetchError = ref<string | null>(null)
  const needsLinkedIssue = ref(false)
  const linkedIssueInput = ref('')

  const inputContent = ref<string>('')
  const inputContentRunId = ref<string | null>(null)
  const inputContentError = ref<string | null>(null)
  const inputContentLoading = ref(false)

  async function loadInputContent(runId: string) {
    if (inputContentRunId.value === runId && inputContent.value) return
    inputContentRunId.value = runId
    inputContentLoading.value = true
    inputContentError.value = null
    inputContent.value = ''
    try {
      const content = await runsStore.readRunInput(runId)
      // Another run's content may have been requested meanwhile — keep that one.
      if (inputContentRunId.value === runId) inputContent.value = content
    } catch (e) {
      if (inputContentRunId.value === runId) inputContentError.value = String(e)
    } finally {
      if (inputContentRunId.value === runId) inputContentLoading.value = false
    }
  }

  async function handleFetch(linkedIssueOverride?: number) {
    const target = detectedRef.value
    if (!target) {
      // fetchError may already name the unmapped repo — don't overwrite that.
      if (!fetchError.value) fetchError.value = t('run.refMustBeUrl')
      return
    }

    fetchError.value = null
    fetching.value = true
    try {
      let run: RunRecord
      if (target.kind === 'issue') {
        run = await runsStore.fetchIssue(projectId.value, target.repoId, target.number)
      } else {
        run = await runsStore.fetchPr(projectId.value, target.repoId, target.number, linkedIssueOverride)
      }
      await runsStore.fetchRuns(projectId.value)
      currentRunId.value = run.id
      needsLinkedIssue.value = false
      linkedIssueInput.value = ''
      fetchOpen.value = false
      await loadInputContent(run.id)
    } catch (e) {
      const msg = String(e)
      if (target.kind === 'pr' && msg.includes('NO_LINKED_ISSUE')) {
        needsLinkedIssue.value = true
        fetchError.value = t('run.prNoLinkedIssue')
      } else {
        fetchError.value = msg
      }
    } finally {
      fetching.value = false
    }
  }

  async function handleSubmitLinkedIssue() {
    const n = parseInt(linkedIssueInput.value.trim())
    if (isNaN(n) || n <= 0) { fetchError.value = t('run.enterValidIssueNumber'); return }
    await handleFetch(n)
  }

  function handleRefInput(val: string) {
    refInput.value = val
    needsLinkedIssue.value = false
    linkedIssueInput.value = ''
    fetchError.value = null
    detectedRef.value = null
    if (!val.trim()) return

    // Stay quiet while a URL is still half-typed — `handleFetch` reports the
    // "not a URL" case on submit. An unmapped repo, by contrast, comes from a
    // fully parsed URL, so it is safe to flag live.
    const parsed = parseIssueOrPrUrl(val)
    if (!parsed) return
    // The URL names its own repo — resolve it rather than trusting a selection,
    // so #N is never pulled from a different repo than the one that was pasted.
    const match = findRepoBySlug(repos.value, parsed.slug, repoSlug)
    if (!match) {
      fetchError.value = t('run.repoNotInProject', { slug: parsed.slug })
      return
    }
    detectedRef.value = {
      kind: parsed.kind,
      number: parsed.number,
      repoId: match.id,
      repoName: match.name,
    }
  }

  return {
    refInput,
    detectedRef,
    fetching,
    fetchOpen,
    fetchError,
    needsLinkedIssue,
    linkedIssueInput,
    inputContent,
    inputContentRunId,
    inputContentError,
    inputContentLoading,
    loadInputContent,
    handleFetch,
    handleSubmitLinkedIssue,
    handleRefInput,
  }
}
