import { registerMessages } from './core'
import { addLazyVietnamese } from './controller'

/**
 * Extra namespaces for the Controller's desktop-browser layout (≥1024px). Only
 * the lazily loaded desktop chunk imports this, so the phone never downloads
 * them. A desktop pane reading another namespace adds it to both globs (as a
 * `{a,b}` brace list once there are several). Vietnamese is fetched only when
 * it shows (see `./controller`).
 */
type LocaleModule = { default: Record<string, unknown> }

// Vite needs literal glob patterns, so the list is spelled out twice.
registerMessages({
  en: import.meta.glob<LocaleModule>(
    './locales/en/{about,capture,common,conductor,dashboard,discord,engines,githubMentions,groups,item,listPane,mcp,nav,palette,prInbox,processes,projectDetail,projects,radar,remoteDesktop,remoteRun,rules,run,sessionLink,sidePanels,skills,slack,slackThread,surfaces}.json',
    { eager: true },
  ),
})
addLazyVietnamese(
  import.meta.glob<LocaleModule>(
    './locales/vi/{about,capture,common,conductor,dashboard,discord,engines,githubMentions,groups,item,listPane,mcp,nav,palette,prInbox,processes,projectDetail,projects,radar,remoteDesktop,remoteRun,rules,run,sessionLink,sidePanels,skills,slack,slackThread,surfaces}.json',
  ),
)
