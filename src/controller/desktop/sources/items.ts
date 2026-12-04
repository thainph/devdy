/**
 * Maps wire protocol todo/note types (controller/protocol.ts) to desktop
 * component types (stores/notes.ts, stores/todos.ts) so the shared item
 * components can be used inside the Remote Control web layout.
 */
import type { NoteInfo, NoteSummary, TodoInfo } from '../../protocol'
import type { Note } from '@/stores/notes'
import type { Todo } from '@/stores/todos'

export function mapNote(w: NoteInfo): Note {
  return {
    id: w.id,
    title: w.title,
    content: w.content,
    project_id: w.project_id ?? null,
    position: 0,
    created_at: w.updated_at,
    updated_at: w.updated_at,
    linked_run_count: 0,
  }
}

export function mapNoteSummary(w: NoteSummary): Note {
  return {
    id: w.id,
    title: w.title,
    // summary carries only preview; full content fetched on demand
    content: w.preview,
    project_id: w.project_id ?? null,
    position: 0,
    created_at: w.updated_at,
    updated_at: w.updated_at,
    linked_run_count: 0,
  }
}

export function mapTodo(w: TodoInfo): Todo {
  return {
    id: w.id,
    text: w.text,
    done: w.done,
    position: 0,
    created_at: w.created_at,
    project_id: w.project_id ?? null,
    due_date: w.due_date ?? null,
    linked_run_count: 0,
  }
}
