import type { JobReminder, RuntimeClientStatusSection } from './v101.ts';

type Background = Extract<RuntimeClientStatusSection, { type: 'background_executions' }>;

type Detail =
  | { kind: 'service' | 'waiting' | 'restore' }
  | { kind: 'long_running' | 'quiet' | 'unchanged_progress'; minutes: number };

function details(job: JobReminder): Detail[] {
  const { activity, reasons, observed_at } = job;
  const result: Detail[] = [];
  if (activity.service) result.push({ kind: 'service' });
  if (activity.waiting) result.push({ kind: 'waiting' });
  for (const kind of reasons) {
    if (kind === 'restore') {
      result.push({ kind });
      continue;
    }
    const baseline = {
      long_running: activity.started_at,
      quiet: activity.last_output_at ?? (activity.continuous_output ? activity.started_at : null),
      unchanged_progress: activity.last_progress_at,
    }[kind];
    if (!baseline) continue;
    const minutes = Math.floor((Date.parse(observed_at) - Date.parse(baseline)) / 60_000);
    if (minutes >= 0) result.push({ kind, minutes });
  }
  return result;
}

export function backgroundWork({ executions, evidence, omitted_count }: Background, limit = 6) {
  const children = evidence.delegates.map(child => ({
    kind: 'child' as const,
    id: child.agent_id,
    name: child.task_name ?? child.agent,
    state: child.waiting_for ?? 'active' as const,
  }));
  const jobs = executions.map((execution, index) => {
    // Executions carry private execution IDs. The paired reminder owns the public job handle.
    const reminder = evidence.jobs[index];
    return {
      kind: 'job' as const,
      id: reminder?.job_id,
      name: execution.tool_name,
      state: execution.state,
      details: reminder ? details(reminder) : [],
    };
  });
  const rows = [
    ...children.filter(child => child.state !== 'active'),
    ...jobs,
    ...children.filter(child => child.state === 'active'),
  ];
  const total = rows.length + omitted_count;
  const visible = rows.slice(0, limit);
  return { total, visible, hidden: total - visible.length };
}
