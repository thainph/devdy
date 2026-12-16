// Which i18n key words an error, warning or job phase, per provider: the backend
// uses the same codes for Slack and Discord, the instructions differ. Pure.
import type { ThreadProvider } from './providerOf.ts'

type HasKey = (key: string) => boolean

function pick(discordKey: string, slackKey: string, provider: ThreadProvider, has: HasKey): string | null {
  const order = provider === 'discord' ? [discordKey, slackKey] : [slackKey]
  return order.find(has) ?? null
}

/**
 * null = no wording for the code (show the raw detail). `remote` (the web client):
 * a token can only be entered in the desktop app, so its codes say so.
 */
export function errorKey(code: string | null, provider: ThreadProvider, has: HasKey, remote = false): string | null {
  const remoteKey = `slackThread.${provider === 'discord' ? 'discordErrorsRemote' : 'errorsRemote'}.${code}`
  if (remote && code && has(remoteKey)) return remoteKey
  return code ? pick(`slackThread.discordErrors.${code}`, `slackThread.errors.${code}`, provider, has) : null
}

export function warningKey(code: string, provider: ThreadProvider, has: HasKey): string | null {
  return pick(`slackThread.discordWarnings.${code}`, `slackThread.warnings.${code}`, provider, has)
}

export function phaseKey(phase: string, provider: ThreadProvider, has: HasKey): string {
  const discord = `slackThread.discordPhase.${phase}`
  return provider === 'discord' && has(discord) ? discord : `slackThread.phase.${phase}`
}
