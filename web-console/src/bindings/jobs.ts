import type { RuntimeClientJob, ToolExecutionResult, UserMessageBlock } from '../../../protocol/app-server/v106';
import type { ToolDetailsModel } from '../presentation/agent/ToolDetails';
import type { Translate } from '../locale/translation';
import { jobStateLabel } from './status-labels';

const object = (value: unknown): Record<string, unknown> | undefined => value !== null && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : undefined;
export const jobStates: readonly RuntimeClientJob['state'][] = ['starting', 'running', 'cancelling', 'publishing_terminal', 'succeeded', 'failed', 'denied', 'cancelled', 'timed_out', 'outcome_unknown'];
export function jobState(value: unknown): RuntimeClientJob['state'] | undefined {
  return typeof value === 'string' && jobStates.includes(value as RuntimeClientJob['state']) ? value as RuntimeClientJob['state'] : undefined;
}
export interface BackgroundLaunch {
  jobId: string;
  state: RuntimeClientJob['state'];
  promoted: boolean;
  output?: string;
  outputPath?: string;
  outputError?: string;
  truncated: boolean;
}

export function snapshotState(status: unknown) {
  if (status === 'completed') return 'succeeded';
  if (status === 'stopping') return 'cancelling';
  if (status === 'settling') return 'publishing_terminal';
  if (status === 'starting' || status === 'running' || status === 'failed' || status === 'denied'
    || status === 'cancelled' || status === 'timed_out' || status === 'outcome_unknown') return status;
}
const string = (value: unknown) => typeof value === 'string' ? value : undefined;
export function bashOutput(value: unknown): string | undefined {
  const data = object(value);
  if (typeof data?.output !== 'string') return;
  return [data.output, string(data.full_output_path), string(data.full_output_error)].filter(Boolean).join('\n');
}
export function backgroundLaunch(value: unknown, name: string): BackgroundLaunch | undefined {
  const data = object(value), state = snapshotState(data?.status);
  if (name !== 'bash' || !state || typeof data?.job_id !== 'string' || !data.job_id
    || data.background_reason !== 'requested' && data.background_reason !== 'foreground_timeout') return;
  return { jobId: data.job_id, promoted: data.background_reason === 'foreground_timeout', state,
    output: string(data.output), outputPath: string(data.full_output_path), outputError: string(data.full_output_error), truncated: data.truncated === true };
}
export function launchResult(result: ToolExecutionResult | undefined, name: string): BackgroundLaunch | undefined {
  if (result?.status.type !== 'success') return;
  const block = result.content?.find(item => item.type === 'json');
  return block && backgroundLaunch(block.value, name);
}
export interface JobResultItem { jobId: string; tool: string; state: RuntimeClientJob['state']; exitCode?: number; output?: string; outputError?: string; owner?: string; label?: string }
export function jobResultOutput(value: unknown): string | undefined {
  const result = object(value), status = object(result?.status);
  const diagnostic = status?.error ?? status?.detail ?? status?.reason;
  const lines = Array.isArray(result?.content) ? result.content.flatMap(block => {
    const item = object(block);
    if (item?.type === 'text' && typeof item.text === 'string') return [item.text];
    if (item?.type === 'json') { const data = object(item.value); return [bashOutput(data) ?? JSON.stringify(item.value, null, 2)]; }
    return [];
  }) : [];
  return [typeof diagnostic === 'string' ? diagnostic : undefined, ...lines].filter(Boolean).join('\n') || undefined;
}
export function outputErrorText(tx: Translate, error: string) {
  return error.includes('execution connection is busy') ? tx('common:activity.job-busy') : error;
}
export function jobResultItems(value: unknown): JobResultItem[] | undefined {
  const data = object(value);
  const list = Array.isArray(data?.jobs);
  const entries = Array.isArray(data?.jobs) ? data.jobs : [data?.job];
  const rows: JobResultItem[] = [];
  for (const entry of entries) {
    const row = object(entry), state = snapshotState(row?.status);
    if (typeof row?.id !== 'string' || typeof row.kind !== 'string' || !state) return;
    const output = [!list && string(data?.output), string(row.detail), string(data?.full_output_path) ?? string(row.full_output_path)].filter(Boolean).join('\n');
    rows.push({ jobId: row.id, tool: row.kind, state, exitCode: typeof row.exit_code === 'number' ? row.exit_code : undefined, owner: string(row.owner_agent_id), label: string(row.label), outputError: string(data?.full_output_error), output: output || undefined });
  }
  return rows;
}
/** Harness job output/list layout, populated only by the recorded native snapshot. */
export function jobDetails(items: readonly JobResultItem[], tx: Translate): ToolDetailsModel {
  return { items: items.map(item => ({ title: item.jobId, subtitle: item.label,
    fields: [{ label: tx('tools:detail.type'), value: item.tool }, ...(item.owner ? [{ label: tx('tools:detail.owner'), value: item.owner }] : []),
      ...(item.outputError ? [{ label: tx('common:activity.job-observation'), value: outputErrorText(tx, item.outputError) }] : [])],
    badge: {
      label: [jobStateLabel(tx, item.state), item.exitCode && tx('tools:copy.exit-value', { p0: item.exitCode })].filter(Boolean).join(' · '),
      tone: item.state === 'succeeded' ? item.exitCode ? 'warning' : 'success'
        : ['failed', 'denied', 'timed_out'].includes(item.state) ? 'error'
        : ['cancelled', 'outcome_unknown', 'cancelling'].includes(item.state) ? 'warning' : 'info',
    },
    code: item.output,
  })), empty: tx('common:activity.no-jobs') };
}
/** Only the runtime's exact terminal-message identity authorizes this format. */
export function backgroundNotice(message: Pick<UserMessageBlock, 'source' | 'id' | 'kind' | 'content'>): (JobResultItem & { output: string }) | undefined {
  if (message.source !== 'runtime' || typeof message.kind === 'object' && message.kind != null || message.content[0]?.type !== 'text' || message.content.slice(1).some(block => block.type !== 'file')) return;
  const text = message.content[0].text;
  const match = /^Job ([1-9]\d{3,18}) \(([^\n]+)\) settled: (\w+)(?:\n\nResult:\n([\s\S]*))?$/.exec(text);
  if (!match || !/^background-exec_[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}-terminal$/.test(message.id)) return;
  const state = jobState(match[3]);
  if (!state || ['starting', 'running', 'cancelling', 'publishing_terminal'].includes(state)) return;
  return { jobId: match[1]!, tool: match[2]!, state, output: match[4] ?? '' };
}
