import type { TodoSnapshot, TodoStatus, TodoTask } from "../protocol/app-server.ts";
import { sanitizeField } from "../sanitize.ts";
import type { PresentationState } from "./state.ts";

export type { TodoSnapshot, TodoStatus, TodoTask };
export const TODO_TOOL_ID = "tool-todo-write";

/** Only the native Conversation snapshot owns the current list. */
export function selectTodos(state: PresentationState | undefined): TodoSnapshot | undefined {
  return isTodoComposed(state) ? state?.todos : undefined;
}

export function isTodoComposed(state: PresentationState | undefined): boolean {
  return state?.effectivePlugins?.todo != null;
}

export function visibleTasks(snapshot: TodoSnapshot): TodoTask[] {
  return snapshot.todos;
}

/** Native totals include tasks outside the loaded prefix. */
export function progress({ counts }: TodoSnapshot): { done: number; total: number } {
  return { done: counts.completed, total: counts.pending + counts.inProgress + counts.completed };
}

export function sanitizeTodos(snapshot: TodoSnapshot): TodoSnapshot {
  return {
    counts: snapshot.counts,
    todos: snapshot.todos.map(({ content, status }) => ({ content: sanitizeField(content), status })),
  };
}
