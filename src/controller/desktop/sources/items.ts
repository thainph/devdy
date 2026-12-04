/**
 * Maps wire protocol todo/note types (controller/protocol.ts) to desktop
 * component types (stores/notes.ts, stores/todos.ts) so the shared item
 * components can be used inside the Remote Control web layout.
 */
import type { NoteInfo, NoteSummary, TodoInfo } from '../../protocol'
import type { NoteSave, TodoSave } from '../../dataStore'
import type { Note } from '@/stores/notes'
import type { Todo } from '@/stores/todos'

export function mapNote(w: NoteInfo): Note {
  return {
    id: w.id,
    title: w.title,
    content: w.content,
    project_id: w.project_id ?? null,
    position: 0,
    // An older Host sends no creation time: the last edit stands in.
    created_at: w.created_at ?? w.updated_at,
    updated_at: w.updated_at,
    linked_run_count: w.linked_run_count ?? 0,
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
    // An older Host sends no creation time: the last edit stands in.
    created_at: w.created_at ?? w.updated_at,
    updated_at: w.updated_at,
    linked_run_count: w.linked_run_count ?? 0,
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
    linked_run_count: w.linked_run_count ?? 0,
  }
}

/** The full note to edit, or null while the selected note is still a list
 * preview: editing a preview would save it over the whole note. */
export function loadedNote(selectedId: string | null, note: NoteInfo | null): NoteInfo | null {
  return selectedId && note?.id === selectedId ? note : null
}

/** A note save from its loaded copy: unchanged fields stay as loaded (and are
 * not sent — dataStore diffs against `base`). */
export function noteSave(
  base: NoteInfo,
  change: { title?: string; content?: string; projectId?: string | null },
): NoteSave {
  return {
    id: base.id,
    title: change.title ?? base.title,
    content: change.content ?? base.content,
    projectId: (change.projectId !== undefined ? change.projectId : base.project_id) ?? '',
    base,
  }
}

/** A todo save from the listed todo (see {@link noteSave}). */
export function todoSave(
  base: TodoInfo,
  change: { text?: string; dueDate?: string | null; projectId?: string | null },
): TodoSave {
  return {
    id: base.id,
    text: change.text ?? base.text,
    dueDate: (change.dueDate !== undefined ? change.dueDate : base.due_date) ?? '',
    projectId: (change.projectId !== undefined ? change.projectId : base.project_id) ?? '',
    base,
  }
}
