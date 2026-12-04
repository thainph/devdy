/**
 * The linked-sessions half of the web Slack / Notes / Todos panes — what the
 * desktop windows do with LinkedSessionsMenu (lib/sessionLinks there):
 *
 * - the target's linked sessions, re-read whenever the pane shows it;
 * - open one: its project tab (usePlatform().openSession);
 * - unlink one (× on its row);
 * - "New session from this …": the Host creates the session unstarted and
 *   linked; its composer gets the target's reference (not sent) and it opens
 *   in its project tab — the desktop main window's `newSessionFromWindow`.
 *
 * Hidden (`enabled` false) when the Host lacks `linked_sessions`.
 */
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { usePlatform } from '@/lib/platform'
import { useToast } from '@/composables/useToast'
import { useChatDraftsStore } from '@/stores/chatDrafts'
import type { SessionLink } from '@/lib/sessionLinks'
import { runDraftKey } from '@/lib/remoteDesktop/linkedRuns'
import { FEATURE_LINKED_SESSIONS, hostHas, type LinkKindWire } from '../protocol'
import { useControllerSession } from '../session'
import { linksSourceFor } from './sources/links'

export function useWebLinks(kind: LinkKindWire) {
  const { t, te } = useI18n()
  const { toast } = useToast()
  const platform = usePlatform()
  const session = useControllerSession()
  const drafts = useChatDraftsStore()
  const source = linksSourceFor(session)

  const enabled = computed(() => hostHas(session.hostFeatures.value, FEATURE_LINKED_SESSIONS))

  /** A refusal code in words: the Slack / data wording when there is one. */
  function describe(reason: string | null): string {
    if (reason && te(`controller.slack.errors.${reason}`)) return t(`controller.slack.errors.${reason}`)
    return session.errors.describe(reason)
  }

  function linksOf(id: string | null | undefined): SessionLink[] {
    return enabled.value && id ? source.linksOf(kind, id) : []
  }

  function load(id: string | null | undefined): void {
    if (enabled.value && id) source.load(kind, id)
  }

  function open(link: SessionLink): void {
    platform.openSession(link.runId, link.projectId)
  }

  async function unlink(id: string | null | undefined, link: SessionLink): Promise<void> {
    if (!id) return
    const reason = await source.unlink(kind, id, link.runId)
    if (reason) toast.error(t('sessionLink.unlinkFailed', { error: describe(reason) }))
  }

  /**
   * A new session in `projectId` linked to the target, its composer prefilled
   * with `text`. Without a project: the desktop's "pick a project first" hint.
   */
  async function newSession(
    id: string | null | undefined,
    projectId: string | null | undefined,
    text: string,
    needProject: string,
  ): Promise<void> {
    if (!id) return
    if (!projectId) {
      toast.info(needProject)
      return
    }
    const outcome = await source.startSession(kind, id, projectId)
    if (!outcome) return
    if (!outcome.ok) {
      toast.error(t('run.createSessionFailed', { error: describe(outcome.reason) }))
      return
    }
    drafts.set(runDraftKey(outcome.runId), { text, images: [], files: [] })
    session.refreshRuns()
    platform.openSession(outcome.runId, projectId)
  }

  return { enabled, linksOf, load, open, unlink, newSession, describe }
}
