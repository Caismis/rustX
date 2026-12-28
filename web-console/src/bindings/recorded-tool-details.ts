import type { TodoSnapshot } from '../../../protocol/app-server/v106';
import type { Translate } from '../locale/translation';
import type { ToolDetailsModel } from '../presentation/agent/ToolDetails';
import { jobDetails, jobResultItems } from './jobs';
import { jobStateLabel } from './status-labels';

const object = (value: unknown): Record<string, unknown> | undefined => value !== null && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : undefined;
const count = (value: unknown): value is number => typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;

/** Finite native result formats. Unsupported/incomplete values retain the ordinary IN/OUT view. */
export function recordedToolDetails(toolId: string | null | undefined, content: readonly { type: string; value?: unknown; text?: string }[] | undefined, tx: Translate): ToolDetailsModel | undefined {
  const blocks = content ?? [], block = blocks.length === 1 ? blocks[0] : undefined;
  const value = block?.type === 'json' ? block.value : undefined, data = object(value);
  if (['tool-job_list', 'tool-job_output', 'tool-job_kill'].includes(toolId ?? '')) {
    const items = jobResultItems(value);
    if (!items) return;
    const details = jobDetails(items, tx), first = items[0];
    return { ...details,
      summary: toolId === 'tool-job_list' ? tx('common:activity.job-count', { count: items.length }) : first ? `${first.jobId} · ${jobStateLabel(tx, first.state)}` : undefined,
      expandedSummary: toolId === 'tool-job_list' ? undefined : first?.jobId,
      caption: [data?.timed_out === true && tx('tools:wait.job-timed-out'), data?.truncated === true && (!data.full_output_error || data.output) && tx('common:activity.job-output-truncated'),
        data?.outcome === 'already_finished' && tx('tools:job.already-finished'), data?.outcome === 'stopped' && tx('tools:job.stopped')].filter(Boolean).join(' · ') || undefined };
  }
  if (['native.create_goal', 'native.get_goal', 'native.update_goal'].includes(toolId ?? '')) {
    const goal = object(data?.goal);
    if (data?.goal === null) return { items: [], empty: tx('tools:detail.goal-empty') };
    if (!goal || typeof goal.objective !== 'string' || !['active', 'paused', 'blocked', 'complete'].includes(String(goal.phase)) || !count(goal.roundsStarted) || !count(goal.maxGoalRounds)) return;
    return { summary: goal.objective, items: [{ title: goal.objective, fields: [
      { label: tx('tools:detail.state'), value: tx(goal.phase === 'complete' ? 'tools:detail.goal-complete' : goal.phase === 'active' ? 'agent:copy.active' : goal.phase === 'paused' ? 'agent:copy.paused' : 'agent:copy.blocked') },
      { label: tx('tools:detail.rounds'), value: `${goal.roundsStarted} / ${goal.maxGoalRounds}` },
      ...(typeof goal.blockedReason === 'string' ? [{ label: tx('tools:detail.reason'), value: goal.blockedReason }] : []),
    ] }] };
  }
}

/** Only the native effect contains the full post-write list, including clears. */
export function todoDetails(snapshot: TodoSnapshot, tx: Translate): ToolDetailsModel {
  const active = snapshot.todos.filter(task => task.status === 'in_progress');
  const progress = tx('tools:todo.completed', { done: snapshot.counts.completed, total: snapshot.todos.length });
  return {
    items: snapshot.todos.map(task => ({ title: task.content, status: { value: task.status,
      label: tx(task.status === 'pending' ? 'tools:detail.todo-pending' : task.status === 'in_progress' ? 'tools:detail.todo-progress' : 'tools:detail.todo-complete') } })),
    summary: active.length ? progress + ' · ' + active[0]!.content : progress,
    summarySuffix: active.length > 1 ? '+' + (active.length - 1) : undefined,
    empty: tx('tools:detail.todo-empty'),
  };
}
