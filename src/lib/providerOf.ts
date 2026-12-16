// Pure helper: derive the provider of a thread from its threadUrl.
// Backend contract: provider is serialized as 'slack' | 'discord'; absent = slack.
import type { SlackThreadSummary } from '../stores/slackThreads.ts'

export type ThreadProvider = 'slack' | 'discord'

/** Derive the provider from the thread's threadUrl (host discord.com = discord, else slack). */
export function providerOf(thread: Partial<Pick<SlackThreadSummary, 'threadUrl' | 'provider'>>): ThreadProvider {
  if (thread.provider === 'discord') return 'discord'
  if (thread.provider === 'slack') return 'slack'
  // Fall back to URL inference if provider field absent (older rows, MCP path).
  try {
    const host = new URL(thread.threadUrl ?? '').hostname.replace(/^www\./, '')
    if (host === 'discord.com' || host.endsWith('.discord.com') || host === 'discordapp.com') {
      return 'discord'
    }
  } catch {
    // Invalid URL: treat as slack
  }
  return 'slack'
}
