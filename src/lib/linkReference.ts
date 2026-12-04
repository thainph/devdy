// The composer reference of a Slack thread / note / todo that a new session is
// started from (lib/sessionLinks re-exports it). Pure: the Remote Control web
// client uses it too, which must not load lib/sessionLinks (Tauri invoke).

/** What a session can be linked to. */
export type LinkKind = 'slack' | 'note' | 'todo'

const REF_TAG: Record<LinkKind, string> = { slack: 'Slack', note: 'Note', todo: 'Todo' }

/**
 * The one-line composer reference the AI resolves through the devdy MCP tools:
 * `[Slack] <title> (id: …)`, `[Note] <title> (id: …)`, `[Todo] (id: …)`.
 */
export function linkReference(kind: LinkKind, id: string, title?: string): string {
  return `[${REF_TAG[kind]}]${title ? ` ${title}` : ''} (id: ${id})`
}
