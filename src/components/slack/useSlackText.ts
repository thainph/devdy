// Wording shared by the Slack threads window and the composer picker: error
// codes (spec §4 / §8.3 + command codes), warnings (§8.4), job status / phase.
// Linked-session labels are composables/useSessionText.
import { useI18n } from 'vue-i18n'
import { errorKey, phaseKey, warningKey } from '@/lib/slackTextKeys'
import { usePlatform } from '@/lib/platform'
import { providerOf, type ThreadProvider } from '@/lib/providerOf'
import type {
  SlackFetchStatus,
  SlackThreadProgress,
  SlackThreadSummary,
} from '@/stores/slackThreads'

export function useSlackText() {
  const { t, te } = useI18n()
  const { isRemote } = usePlatform()

  /** Human text for an error code; unknown codes fall back to the raw detail. */
  function errorText(code: string | null, detail?: string | null, provider: ThreadProvider = 'slack'): string {
    const d = detail ?? ''
    const key = errorKey(code, provider, te, isRemote)
    if (key) return t(key, { detail: d || code || '' })
    return t('slackThread.errors.unknown', { detail: d || code || '?' })
  }

  function warningText(code: string, provider: ThreadProvider = 'slack'): string {
    const key = warningKey(code, provider, te)
    return key ? t(key) : code
  }

  function statusLabel(status: SlackFetchStatus): string {
    return t(`slackThread.status.${status}`)
  }

  /** "Downloading files 3/8"; without a progress event, the status alone. */
  function progressLabel(
    thread: Pick<SlackThreadSummary, 'fetchStatus'> & Partial<Pick<SlackThreadSummary, 'threadUrl' | 'provider'>>,
    progress?: SlackThreadProgress | null,
  ): string {
    if (!progress || progress.status !== thread.fetchStatus) return statusLabel(thread.fetchStatus)
    const base = t(phaseKey(progress.phase, providerOf(thread), te))
    return progress.total != null && progress.phase !== 'done'
      ? `${base} ${progress.done}/${progress.total}`
      : `${base}…`
  }

  return { errorText, warningText, statusLabel, progressLabel }
}
