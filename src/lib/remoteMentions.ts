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


export type MentionCategory = 'reply' | 'fyi' | 'done'

export interface MentionCategoryLike {
  category?: string | null
  answered?: boolean
}

/** A mention's category; one the Host has not sorted is waiting for a reply
 * until it is answered (as on the desktop). */
export function mentionCategory(m: MentionCategoryLike): MentionCategory {
  if (m.category === 'reply' || m.category === 'fyi' || m.category === 'done') return m.category
  return m.answered ? 'done' : 'reply'
}

/** Mentions waiting for the user's reply (the Mention tab badge). */
export function mentionsToReply(items: readonly MentionCategoryLike[] | null): number {
  return items ? items.filter((m) => mentionCategory(m) === 'reply').length : 0
}
