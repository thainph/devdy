/**
 * The web desktop layout's todo AI (host feature `focus_ai`): 🚀 Start with AI
 * (`todo_start_ai`, the ack names the new session) and ✨ Suggest
 * (`focus_ai_suggest`, answered later by a `focus_ai_result`), with the
 * desktop's error toasts (components/focus/useFocusAiActions). `running` maps
 * a key (`suggest:<url>`) to its request for the spinners, as the desktop's
 * focusAi store does; one suggestion per key at a time.
 */
import { computed, onBeforeUnmount, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { useToast } from '@/composables/useToast'
import type { AiSuggestion } from '@/lib/focus'
import { focusAiCancelCmd, focusAiSuggestCmd, hostHas, todoStartAiCmd } from '../protocol'
import { useControllerSession } from '../session'

/** How long a suggestion may take before the wait is given up. */
const SUGGEST_TIMEOUT_MS = 5 * 60_000

function newId(): string {
  return typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID()
    : `${Date.now()}-${Math.random().toString(36).slice(2)}`
}

/** A refusal's short code, carried by the rejected promise. */
export class WebAiError extends Error {
  constructor(readonly code: string) {
    super(code)
  }
}

export function useWebFocusAi() {
  const { t, te } = useI18n()
  const { toast } = useToast()
  const session = useControllerSession()

  /** The Host can run it (and the session negotiated Focus). */
  const enabled = computed(() => hostHas(session.hostFeatures.value, 'focus_ai'))

  /** A code in the user's language (cancel is silent). */
  function errorText(code: string | null | undefined): string | null {
    if (code === 'cancelled') return null
    if (code && te(`focus.ai.errors.${code}`)) return t(`focus.ai.errors.${code}`, { detail: '' })
    return t('focus.ai.errors.unknown', { detail: code ?? '' })
  }
  function fail(e: unknown) {
    const msg = errorText(e instanceof WebAiError ? e.code : String(e))
    if (msg) toast.error(msg)
  }

  // ── 🚀 Start with AI ──────────────────────────────────────────────────────

  /** One id per todo being started: a re-send after a lost ack starts it once. */
  const startIds = new Map<string, string>()

  /** Start a session on the todo; resolves to its run id (toasts on failure).
   * `onProjectRequired`: the Host found it without a project (filed elsewhere
   * meanwhile) — the caller asks for one instead of the error toast. */
  function startWithAi(todoId: string, opts: { onProjectRequired?: () => void } = {}): Promise<string | null> {
    let id = startIds.get(todoId)
    if (!id) startIds.set(todoId, (id = newId()))
    return new Promise((resolve) => {
      const sent = session.send(todoStartAiCmd(todoId, id), (accepted, reason, runId) => {
        if (accepted && runId) {
          startIds.delete(todoId)
          toast.success(t('focus.ai.started'))
          resolve(runId)
          return
        }
        // Refused (not lost): the next press is a new request.
        if (reason !== 'host_ack_timeout') startIds.delete(todoId)
        if (reason === 'project_required' && opts.onProjectRequired) opts.onProjectRequired()
        else fail(new WebAiError(reason ?? 'failed'))
        resolve(null)
      })
      if (!sent) {
        fail(new WebAiError('not_connected'))
        resolve(null)
      }
    })
  }

  // ── ✨ Suggest ─────────────────────────────────────────────────────────────

  const running = ref<Record<string, string>>({})
  const waiting = new Map<
    string,
    { resolve: (s: AiSuggestion) => void; reject: (e: WebAiError) => void; timer: ReturnType<typeof setTimeout> }
  >()

  function settle(requestId: string, out: { ok: true; s: AiSuggestion } | { ok: false; code: string }) {
    const w = waiting.get(requestId)
    if (!w) return
    clearTimeout(w.timer)
    waiting.delete(requestId)
    const next = { ...running.value }
    for (const [k, v] of Object.entries(next)) if (v === requestId) delete next[k]
    running.value = next
    if (out.ok) w.resolve(out.s)
    else w.reject(new WebAiError(out.code))
  }

  const offResult = session.onFrame('focus_ai_result', (p) => {
    if (p.ok && p.result) settle(p.request_id, { ok: true, s: p.result })
    else settle(p.request_id, { ok: false, code: p.error ?? 'failed' })
  })

  const isRunning = (key: string) => !!running.value[key]

  /** Ask the Host to read the source and suggest the todo's fields. */
  function suggest(sourceUrl: string, projectId: string | null, title: string | null): Promise<AiSuggestion> {
    const key = `suggest:${sourceUrl.trim()}`
    if (running.value[key]) return Promise.reject(new WebAiError('busy'))
    const requestId = newId()
    running.value = { ...running.value, [key]: requestId }
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => settle(requestId, { ok: false, code: 'timeout' }), SUGGEST_TIMEOUT_MS)
      waiting.set(requestId, { resolve, reject, timer })
      const sent = session.send(focusAiSuggestCmd({ requestId, sourceUrl, projectId, title }), (accepted, reason) => {
        if (!accepted) settle(requestId, { ok: false, code: reason ?? 'failed' })
      })
      if (!sent) settle(requestId, { ok: false, code: 'not_connected' })
    })
  }

  function cancel(key: string) {
    const requestId = running.value[key]
    if (!requestId) return
    session.send(focusAiCancelCmd(requestId))
    settle(requestId, { ok: false, code: 'cancelled' })
  }

  onBeforeUnmount(() => {
    offResult()
    for (const id of [...waiting.keys()]) settle(id, { ok: false, code: 'cancelled' })
  })

  return { enabled, startWithAi, suggest, cancel, isRunning, fail, errorText }
}
