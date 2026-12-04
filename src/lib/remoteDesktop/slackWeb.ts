// Pure helpers of the web Slack pane (src/controller/desktop/views/SlackPane.vue):
// the search fallback for a Host without `slack_parity`, the error wording
// that keeps a Host refusal's code, and a draft's reply `client_msg_id`.
// Unit-tested in src/lib/__tests__/remoteSlack.test.mjs.

/** The fields an older Host's list rows can be searched on. */
export interface SlackSearchFields {
  title: string
  channel: string | null
  workspace: string | null
  preview: string
  last_text?: string | null
}

/** The desktop's search (`store::matches_query`): any field contains the
 * trimmed query, case-insensitively. Message text is only searched by a Host
 * with `slack_parity`; this fallback covers what the rows carry. */
export function matchesSlackQuery(row: SlackSearchFields, query: string): boolean {
  const q = query.trim().toLowerCase()
  if (!q) return true
  return [row.title, row.channel, row.workspace, row.preview, row.last_text]
    .some((f) => typeof f === 'string' && f.toLowerCase().includes(q))
}

/**
 * A refusal as the shared Slack components expect it: `"<code>: "` when the
 * desktop has wording for the code (`useSlackText().errorText` words it like
 * the desktop), else the sentence the controller already put it in.
 */
export function slackRefusal(reason: string | null, knows: (code: string) => boolean, sentence: string): string {
  return reason && /^[a-z_]+$/.test(reason) && knows(reason) ? `${reason}: ` : sentence
}

/** Whether `p` is a URL the web may load as an image source: a fetched
 * image (`blob:`) or a public https avatar. Never a Host path. */
export function webImageSrc(p: string): string | null {
  return /^(blob:|https:\/\/)/i.test(p) ? p : null
}
