import {
  type TodoSnapshot,
  type TodoStatus,
  type TodoTask,
  progress,
  visibleTasks,
} from "../../presentation/todos.ts";
import { role } from "../theme.ts";
import { clipText } from "./tool-renderers.ts";

/** The content rows the panel may draw, heading and `+N more` included. */
export const TODO_PANEL_ROWS = 12;

const MINIMUM_ROWS = 3;

const GLYPH: Record<TodoStatus, string> = {
  pending: "○",
  in_progress: "◐",
  completed: "✓",
};

export interface TodoPanelLayout {
  /** Terminal width available to the panel. */
  columns: number;
  /** The content-row budget. Defaults to {@link TODO_PANEL_ROWS}. */
  rows?: number;
  /** Exact native records outside this view's loaded prefix. */
  deferredTasks?: string;
}

/**
 * The panel, or an empty string when there is nothing to show.
 *
 * An empty string means "draw nothing at all": a conversation that never
 * tracked tasks, and one whose list was cleared, both leave the area above
 * the editor exactly as it was before the tool existed.
 */
export function renderTodoPanel(
  snapshot: TodoSnapshot | undefined,
  layout: TodoPanelLayout,
): string {
  if (snapshot === undefined) {
    return "";
  }
  const tasks = visibleTasks(snapshot);
  if (tasks.length === 0) {
    return layout.deferredTasks ? deferredTodoNotice(layout.deferredTasks) : "";
  }
  const { done, total } = progress(snapshot);
  const complete = done === total;
  const heading = `${complete ? role.meta("○") : role.accent("●")} ${
    complete ? role.meta(`Todos (${done}/${total})`) : role.strong(`Todos (${done}/${total})`)
  }`;

  const budget = Math.max(layout.rows ?? TODO_PANEL_ROWS, MINIMUM_ROWS);
  const { shown, hiddenCompleted, hiddenUnfinished } = fit(tasks, budget);
  const hidden = hiddenCompleted + hiddenUnfinished;
  const width = Math.max(layout.columns - 4, 20);

  const rows = shown.map((task, index) => {
    const last = index === shown.length - 1 && hidden === 0;
    const prefix = role.chrome(last ? "└─" : "├─");
    return `${prefix} ${clipText(renderRow(task), width)}`;
  });
  if (hidden > 0) {
    rows.push(`${role.chrome("└─")} ${role.meta(summarizeHidden(hiddenCompleted, hiddenUnfinished))}`);
  }
  return [heading,
    ...rows, ...(layout.deferredTasks ? [deferredTodoNotice(layout.deferredTasks)] : [])].join("\n");
}

/** The loaded native task page, grouped by status, for `/todos`. */
export function renderTodoInspection(
  snapshot: TodoSnapshot | undefined,
  composed = true,
  deferredTasks?: string,
): string {
  if (!composed) {
    return "The Todo Extension is off for this generation. Set agent.tools.native.todo to direct or code_mode for the next admission.";
  }
  if (deferredTasks && snapshot !== undefined && visibleTasks(snapshot).length === 0) {
    return deferredTodoNotice(deferredTasks);
  }
  if (snapshot === undefined || visibleTasks(snapshot).length === 0) {
    return "No tasks yet. The agent creates them with todo_write as it plans multi-step work.";
  }
  const tasks = visibleTasks(snapshot);
  const { done, total } = progress(snapshot);
  const inProgress = tasks.filter((task) => task.status === "in_progress");
  const pending = tasks.filter((task) => task.status === "pending");
  const completed = tasks.filter((task) => task.status === "completed");

  const counts = [
    `${done}/${total} completed`,
    snapshot.counts.inProgress > 0 ? `${snapshot.counts.inProgress} in progress` : undefined,
    snapshot.counts.pending > 0 ? `${snapshot.counts.pending} pending` : undefined,
  ].filter((count): count is string => count !== undefined);

  const sections: string[] = [counts.join(" · ")];
  for (const [title, group] of [
    ["In progress", inProgress],
    ["Pending", pending],
    ["Completed", completed],
  ] as const) {
    if (group.length === 0) {
      continue;
    }
    sections.push(
      [role.strong(title), ...group.map((task) => `  ${renderRow(task)}`)].join("\n"),
    );
  }
  return [...sections, ...(deferredTasks ? [deferredTodoNotice(deferredTasks)] : [])].join("\n\n");
}

export function deferredTodoRecords(
  frontiers: readonly import("../../../../protocol/app-server/v103.ts").CollectionFrontier[] | undefined,
): string | undefined {
  const field = frontiers?.find(value => value.domain === "todos.todos");
  return field && BigInt(field.total) > BigInt(field.loaded) ? field.total : undefined;
}

function deferredTodoNotice(total: string): string {
  return `Todo content deferred (${total} native task records). Read /observation todos.todos.`;
}

function renderRow(task: TodoTask): string {
  const glyph = statusStyle(task.status)(GLYPH[task.status]);
  return `${glyph} ${task.status === "completed" ? role.meta(task.content) : task.content}`;
}

function statusStyle(status: TodoStatus): (value: string) => string {
  switch (status) {
    case "in_progress":
      return role.pending;
    case "completed":
      return role.success;
    default:
      return role.chrome;
  }
}

function fit(
  tasks: TodoTask[],
  budget: number,
): { shown: TodoTask[]; hiddenCompleted: number; hiddenUnfinished: number } {
  const forRows = budget - 1;
  if (tasks.length <= forRows) {
    return { shown: tasks, hiddenCompleted: 0, hiddenUnfinished: 0 };
  }
  const room = forRows - 1;
  const completedIndices = tasks
    .map((task, index) => ({ task, index }))
    .filter((entry) => entry.task.status === "completed")
    .map((entry) => entry.index);

  const dropped = new Set<number>();
  let hiddenCompleted = 0;
  for (
    let cursor = completedIndices.length - 1;
    cursor >= 0 && tasks.length - dropped.size > room;
    cursor -= 1
  ) {
    const index = completedIndices[cursor];
    if (index === undefined) continue;
    dropped.add(index);
    hiddenCompleted += 1;
  }

  const kept = tasks.filter((_, index) => !dropped.has(index));
  const shown = kept.slice(0, Math.max(room, 0));
  const hiddenUnfinished = kept.length - shown.length;
  return { shown, hiddenCompleted, hiddenUnfinished };
}

function summarizeHidden(completed: number, unfinished: number): string {
  const parts = [
    completed > 0 ? `${completed} completed` : undefined,
    unfinished > 0 ? `${unfinished} unfinished` : undefined,
  ].filter((part): part is string => part !== undefined);
  return `+${completed + unfinished} more (${parts.join(", ")})`;
}
