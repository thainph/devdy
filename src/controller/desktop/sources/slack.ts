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
} from '../../protocol'
import type {
  SlackThreadSummary,
  SlackThreadView,
  SlackMessage,
  SlackFile,
  SlackUser,
  SlackFetchStatus,
} from '@/stores/slackThreads'
import type { createSlackStore } from '../../slackStore'
import { computed } from 'vue'

const VALID_STATUSES: SlackFetchStatus[] = ['pending', 'fetching', 'translating', 'ready', 'error']
function toStatus(s: string): SlackFetchStatus {
  return VALID_STATUSES.includes(s as SlackFetchStatus) ? (s as SlackFetchStatus) : 'pending'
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
    workspaceDomain: null,
    teamId: null,
    channel: w.channel,
    channelId: null,
    threadUrl: w.thread_url,
    threadTs: null,
    fetchStatus: toStatus(w.fetch_status),
    fetchErrorCode: null,
    fetchError: null,
    fetchedAt: w.fetched_at,
    replyCount: w.reply_count,
    lastReplyTs: null,
    lastReplyAt: w.last_reply_at,
    newCount: w.new_count,
    warnings: [],
    legacy: false,
    fileCount: 0,
    linkedRunCount: 0,
    preview: w.preview,
  }
}

function mapFile(f: SlackFileInfo, ts: string, index: number): SlackFile {
  return {
    id: `${ts}-${index}`,
    slackFileId: null,
    messageTs: ts,
    name: f.name,
    title: null,
    mime: f.mimetype,
    filetype: f.name.split('.').pop() ?? null,
    size: f.size,
    filePath: null,
    downloadStatus: 'pending',
    downloadError: null,
    width: null,
    height: null,
    permalink: f.permalink,
    isImage: false,
  }
}

function mapMessage(m: SlackMessageInfo, index: number): SlackMessage {
  const fileIds = m.files.map((_, i) => `${m.ts}-${i}`)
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
    textVi: m.text_original ? m.text : null,
    translateStatus: m.text_original ? 'done' : 'pending',
    translateError: null,
    editedTs: m.edited ? m.ts : null,
    postedAt: m.posted_at,
    reactions: [],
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

export function mapThreadView(w: SlackThreadDetailInfo): SlackThreadView {
  const summary = mapThreadSummary(w)
  const files: SlackFile[] = []
  for (const m of w.messages) {
    m.files.forEach((f, i) => files.push(mapFile(f, m.ts, i)))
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
    legacyContent: null,
    lastReplyTs: lastMsg?.ts ?? null,
  }
}

/** Create a reactive source backed by the controller's slackStore. */
export function createSlackSource(slackStore: ReturnType<typeof createSlackStore>) {
  return {
    threads: computed(() => slackStore.state.threads?.map(mapThreadSummary) ?? null),
    detail: computed(() => (slackStore.state.detail ? mapThreadView(slackStore.state.detail) : null)),
  }
}
