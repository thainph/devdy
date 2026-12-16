// Slack workspaces and auto-translation settings (pure; shared by the desktop
// and the Remote Control web client).
import type { ThreadProvider } from './providerOf.ts'

/** A connected Slack workspace (backend `SlackAccount`). Never carries its token. */
export interface SlackAccount {
  id: string
  teamName: string | null
  host: string | null
  userName: string | null
  /** null = the Host did not say (the web's read-only list). */
  isBot: boolean | null
  /** The token has been accepted by Slack at least once. */
  verified: boolean
  /** Scopes the token lacks; null = not checked yet. */
  missingScopes: string[] | null
}

/** User Token Scopes a Slack app needs for threads (setup guide). */
export const SLACK_SCOPES =
  'channels:history groups:history channels:read groups:read users:read files:read chat:write'

/** The list with `account` in it: replaced in place, or added last. */
export function upsertSlackAccount(list: SlackAccount[], account: SlackAccount): SlackAccount[] {
  return list.some((a) => a.id === account.id)
    ? list.map((a) => (a.id === account.id ? account : a))
    : [...list, account]
}

/** Settings key and default of each provider's auto-translation. */
const AUTO_TRANSLATE: Record<ThreadProvider, { key: string; fallback: boolean }> = {
  slack: { key: 'slackAutoTranslate', fallback: true },
  discord: { key: 'discordAutoTranslate', fallback: false },
}

export function autoTranslateKey(provider: ThreadProvider): string {
  return AUTO_TRANSLATE[provider].key
}

/** Whether new messages of `provider` are translated; a key never saved = its default. */
export function autoTranslateOn(settings: object | null | undefined, provider: ThreadProvider): boolean {
  const { key, fallback } = AUTO_TRANSLATE[provider]
  const v = (settings as Record<string, unknown> | null | undefined)?.[key]
  return v === undefined || v === null || v === '' ? fallback : String(v) === 'true'
}
