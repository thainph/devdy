// Pure logic behind the Remote Controller's Mentions tab: which action a
// mention's button offers. Tauri- and i18n-free so node:test can run it.

/** What a mention's button does (and says). */
export type MentionAction = 'starting' | 'view' | 'check'

/**
 * One decision for both the button's label and its tap, as on the desktop
 * (`checkStatusOf`): a mention linked to a session — whatever that session's
 * status, failed and cancelled included — opens it (the Host opens a linked
 * session rather than start a second one); otherwise it starts a check.
 */
export function mentionAction(existingRunId: string | null, busy: boolean): MentionAction {
  if (busy) return 'starting'
  return existingRunId ? 'view' : 'check'
}

