// Lateness of the Remote Control web Todos list, from the Host's todo rows
// (controller/protocol TodoInfo) instead of the desktop's Focus board: the
// same lib/focusRadar classification, so the "N late" badge, the status filter
// and its counts, the urgency sort and the "Nd late" chips match the desktop.
//
// The Host sends each todo's effective due moment (deadline + time, or the end
// of its working day); an older Host does not, and the deadline then counts
// from the browser's clock with `workEnd` as the time. Pure, for node:test.
import { classifyTodo, type FocusRadarItem } from './focusRadar.ts'
import { daysUntil } from './deliveryRadar.ts'
import type { FocusItem, FocusTodo, TodoPriority, TodoStatus } from './focus.ts'

/** The fields of a wire todo the lateness reads. */
export interface LatenessTodo {
  id: string
  text: string
  done: boolean
  created_at: string
  project_id?: string | null
  due_date?: string | null
  due_time?: string | null
  completed_at?: string | null
  status?: TodoStatus | null
  priority?: TodoPriority | null
  estimate_min?: number | null
  snoozed_until?: string | null
  effective_due?: string | null
  linked_run_count?: number
}

const HM = /^([01]\d|2[0-3]):([0-5]\d)$/
const YMD = /^(\d{4})-(\d{2})-(\d{2})$/

/**
 * When the todo is due: the Host's `effective_due`, else its deadline at
 * `due_time` (or `workEnd`) in the browser's zone; null without a deadline.
 */
export function effectiveDue(t: LatenessTodo, workEnd = '18:00'): string | null {
  if (t.effective_due) return t.effective_due
  const d = YMD.exec(t.due_date ?? '')
  if (!d) return null
  const hm = HM.exec(t.due_time ?? '') ?? HM.exec(workEnd) ?? HM.exec('18:00')!
  return new Date(Number(d[1]), Number(d[2]) - 1, Number(d[3]), Number(hm[1]), Number(hm[2])).toISOString()
}

function focusTodo(t: LatenessTodo): FocusTodo {
  return {
    id: t.id,
    text: t.text,
    done: t.done,
    position: 0,
    created_at: t.created_at,
    project_id: t.project_id ?? null,
    due_date: t.due_date ?? null,
    due_time: t.due_time ?? null,
    priority: t.priority ?? 2,
    estimate_min: t.estimate_min ?? null,
    estimate_source: null,
    status: t.status ?? 'todo',
    snoozed_until: t.snoozed_until ?? null,
    remind_at: null,
    source_type: null,
    source_ref: null,
    source_url: null,
    started_at: null,
    completed_at: t.completed_at ?? null,
    actual_min: null,
    ai_plan: null,
    ai_analyzed_at: null,
    updated_at: null,
    linked_run_count: t.linked_run_count ?? 0,
  }
}

/** Open todos by id → their lateness (done ones are absent), like lib/focusRadar `latenessById`. */
export function remoteLatenessById(
  todos: LatenessTodo[],
  now: number,
  workEnd = '18:00',
): Record<string, FocusRadarItem> {
  const out: Record<string, FocusRadarItem> = {}
  for (const t of todos) {
    if (t.done) continue
    const item: FocusItem = {
      todo: focusTodo(t),
      bucket: 'later',
      // No board score on the web: ties fall back to the deadline order.
      score: 0,
      reasons: [],
      start_by: null,
      effective_due: effectiveDue(t, workEnd),
      effective_estimate_min: t.estimate_min ?? 0,
      estimate_missing: t.estimate_min == null,
    }
    out[t.id] = { item, radar: classifyTodo(item, now), daysLeft: daysUntil(item.todo.due_date, now) }
  }
  return out
}
