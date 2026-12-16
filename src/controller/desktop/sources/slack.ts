/**
 * Maps wire protocol Slack types (controller/protocol.ts) to desktop component
 * types (stores/slackThreads.ts) so the shared Slack components can be used
 * inside the Remote Control web layout without any Tauri dependency.
 */
import type {
  SlackThreadSummaryInfo,
  SlackThreadDetailInfo,
  SlackMessageInfo,
  SlackFileInfo,
  SlackProgressInfo,
} from '../../protocol'
import type {
  SlackThreadSummary,
  SlackThreadView,
  SlackMessage,
  SlackFile,
  SlackUser,
  SlackFetchStatus,
  SlackDownloadStatus,
  SlackProgressPhase,
  SlackThreadProgress,
  SlackTranslateStatus,
} from '@/stores/slackThreads'
import type { createSlackStore } from '../../slackStore'
import { computed } from 'vue'

const VALID_STATUSES: SlackFetchStatus[] = ['pending', 'fetching', 'translating', 'ready', 'error']
function toStatus(s: string): SlackFetchStatus {
  return VALID_STATUSES.includes(s as SlackFetchStatus) ? (s as SlackFetchStatus) : 'pending'
}

const DOWNLOAD_STATUSES: SlackDownloadStatus[] = ['done', 'pending', 'error', 'too_large', 'unavailable']
const TRANSLATE_STATUSES: SlackTranslateStatus[] = ['pending', 'done', 'skipped', 'error']
const PHASES: SlackProgressPhase[] = ['queued', 'auth', 'messages', 'users', 'files', 'translate', 'done']

/** A job's progress (`slack_thread_progress`) as the desktop's event. */
export function mapProgress(p: SlackProgressInfo): SlackThreadProgress {
  return {
    id: p.id,
    status: toStatus(p.status),
    phase: PHASES.includes(p.phase as SlackProgressPhase) ? (p.phase as SlackProgressPhase) : 'queued',
    done: p.done,
    total: p.total,
    errorCode: p.error_code,
    error: null,
  }
}

export function mapThreadSummary(w: SlackThreadSummaryInfo): SlackThreadSummary {
  return {
    id: w.id,
    title: w.title,
    titleCustom: w.title_custom,
    projectId: w.project_id,
    position: 0,
    createdAt: w.updated_at,
    updatedAt: w.updated_at,
    workspace: w.workspace,
    workspaceDomain: w.workspace_domain ?? null,
    teamId: w.team_id ?? null,
    channel: w.channel,
    channelId: null,
    threadUrl: w.thread_url,
    threadTs: null,
    provider: w.provider,
    fetchStatus: toStatus(w.fetch_status),
    fetchErrorCode: w.fetch_error_code ?? null,
    fetchError: w.fetch_error ?? null,
    fetchedAt: w.fetched_at,
    replyCount: w.reply_count,
    lastReplyTs: null,
    lastReplyAt: w.last_reply_at,
    newCount: w.new_count,
    warnings: w.warnings ?? [],
    legacy: w.legacy ?? false,
    fileCount: 0,
    linkedRunCount: w.linked_run_count ?? 0,
    untranslatedCount: w.untranslated_count,
    preview: w.preview,
  }
}

/** A message file's id: the Host's (`slack_parity`), else one made up. */
function fileId(f: SlackFileInfo, ts: string, index: number): string {
  return f.id ?? `${ts}-${index}`
}

/** `urls`: images fetched so far (file id → `blob:` URL): an image shows
 * (thumbnail, lightbox) once its bytes arrived; until then it is a file card. */
function mapFile(f: SlackFileInfo, ts: string, index: number, urls: Record<string, string>): SlackFile {
  const id = fileId(f, ts, index)
  const url = urls[id]
  const loaded = f.is_image && !!url && url !== 'failed'
  const status = f.download_status as SlackDownloadStatus | null
  return {
    id,
    slackFileId: null,
    messageTs: ts,
    name: f.name,
    title: f.title ?? null,
    mime: f.mimetype,
    filetype: f.filetype ?? f.name.split('.').pop() ?? null,
    size: f.size,
    filePath: loaded ? url : null,
    downloadStatus: status && DOWNLOAD_STATUSES.includes(status) ? status : 'pending',
    downloadError: null,
    width: f.width ?? null,
    height: f.height ?? null,
    permalink: f.permalink,
    isImage: loaded,
  }
}

/** The images of a thread the Host can hand over (`slack_file_get`). */
export function fetchableImages(w: SlackThreadDetailInfo): string[] {
  const ids: string[] = []
  for (const m of w.messages) m.files.forEach((f) => f.is_image && f.id && ids.push(f.id))
  return ids
}

function translateStatus(m: SlackMessageInfo): SlackTranslateStatus {
  const s = m.translate_status as SlackTranslateStatus | null
  if (s && TRANSLATE_STATUSES.includes(s)) return s
  return m.text_original ? 'done' : 'pending'
}

function mapMessage(m: SlackMessageInfo, index: number): SlackMessage {
  const fileIds = m.files.map((f, i) => fileId(f, m.ts, i))
  const status = translateStatus(m)
  return {
    ts: m.ts,
    seq: index,
    userId: m.user_id,
    botId: m.is_bot ? (m.user_id ?? 'bot') : null,
    authorName: m.author_name,
    // Web: use CDN URL as path; SlackAvatar handles http:// directly
    avatarPath: m.avatar_url ?? null,
    subtype: m.subtype,
    textRaw: m.text_original ?? m.text,
    // Translated to the same text (the Host sends no original then): as the
    // desktop, a Vietnamese text equal to the original — no "Not translated" tag.
    textVi: m.text_original ? m.text : status === 'done' ? m.text : null,
    translateStatus: status,
    translateError: m.translate_error ?? null,
    editedTs: m.edited ? m.ts : null,
    postedAt: m.posted_at,
    reactions: m.reactions ?? [],
    fileIds,
  }
}

function mapUsers(
  wireUsers: Record<string, { name: string; real_name: string | null; avatar_url: string | null; is_bot: boolean }>,
): Record<string, SlackUser> {
  const result: Record<string, SlackUser> = {}
  for (const [id, u] of Object.entries(wireUsers)) {
    result[id] = {
      userId: id,
      displayName: u.name,
      realName: u.real_name,
      // Web: CDN URL used directly (SlackAvatar handles http://)
      avatarPath: u.avatar_url ?? null,
      isBot: u.is_bot,
    }
  }
  return result
}

export function mapThreadView(w: SlackThreadDetailInfo, urls: Record<string, string> = {}): SlackThreadView {
  const summary = mapThreadSummary(w)
  const files: SlackFile[] = []
  for (const m of w.messages) {
    m.files.forEach((f, i) => files.push(mapFile(f, m.ts, i, urls)))
  }
  const messages = w.messages.map((m, i) => mapMessage(m, i))
  const users = mapUsers(w.users)
  const lastMsg = messages[messages.length - 1]
  return {
    ...summary,
    messages,
    users,
    channels: w.channels,
    files,
    legacyContent: w.legacy_content ?? null,
    lastReplyTs: lastMsg?.ts ?? null,
  }
}

/** Create a reactive source backed by the controller's slackStore. */
export function createSlackSource(slackStore: ReturnType<typeof createSlackStore>) {
  return {
    threads: computed(() => slackStore.state.threads?.map(mapThreadSummary) ?? null),
    detail: computed(() =>
      slackStore.state.detail ? mapThreadView(slackStore.state.detail, slackStore.state.files) : null,
    ),
    progress: computed(() => {
      const out: Record<string, SlackThreadProgress> = {}
      for (const [id, p] of Object.entries(slackStore.state.progress)) out[id] = mapProgress(p)
      return out
    }),
  }
}
