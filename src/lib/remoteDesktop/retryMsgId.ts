// The `client_msg_id` of a create form (web Notes / Todos "+ New"): the same id
// for a retry of the very same content after a failed save — so a save whose
// ack was lost but which the Host applied is not added twice — and a fresh
// one as soon as the content changed (the Host would otherwise answer the
// edited draft with the first attempt's item). Pure; unit-tested in
// src/lib/__tests__/remoteLinks.test.mjs.

export interface RetryMsgId {
  /** The id to send with `content` (any serialisable value). */
  idFor: (content: unknown) => string
  /** The save went through: the next one is a new item. */
  done: () => void
}

export function createRetryMsgId(newId: () => string): RetryMsgId {
  let last: { id: string; key: string } | null = null
  return {
    idFor(content) {
      const key = JSON.stringify(content)
      if (!last || last.key !== key) last = { id: newId(), key }
      return last.id
    },
    done() {
      last = null
    },
  }
}
