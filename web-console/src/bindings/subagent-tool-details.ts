import { parseModelToolCall } from '../../../protocol/app-server/model-tool-call';
import type { CardTool } from './tools';
import type { TranslationKey } from '../locale/translation';

export interface Activation {
  instance: string; conversation: string; nativeId: string;
  task: string; publicId: string;
}
export interface AgentToolItem {
  activation?: Activation; unavailable?: boolean; profile?: string; once?: boolean; reason?: TranslationKey;
  outcome?: TranslationKey; jobs?: string[]; truncated?: boolean; archive?: string; message?: string;
  name?: string; agentId?: string; text?: string;
  status?: TranslationKey; tone?: 'ongoing' | 'done' | 'warning' | 'error' | 'idle';
}
export interface AgentToolDetails {
  target?: string; task?: string; items: AgentToolItem[];
  count?: number; running?: number;
}
const object = (value: unknown): Record<string, unknown> | undefined => value !== null && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : undefined;
const string = (value: unknown) => typeof value === 'string' ? value : undefined;
const states: Record<string, Pick<AgentToolItem, 'status' | 'tone'>> = {
  unknown: { status: 'common:state.uncertain', tone: 'warning' },
  stopping: { status: 'common:activity.stopping', tone: 'warning' },
  completed: { status: 'common:state.succeeded', tone: 'done' },
  timed_out: { status: 'common:state.timed_out', tone: 'warning' },
  limit_exceeded: { status: 'tools:wait.limit-exceeded', tone: 'warning' },
  failed: { status: 'common:state.failed', tone: 'error' },
  cancelled: { status: 'common:state.cancelled', tone: 'warning' },
  running: { status: 'common:subagents.active', tone: 'ongoing' },
};
export function activationReceipt(raw: unknown): AgentToolItem | undefined {
  const value = object(raw);
  if (!value) return;
  const task = string(value.agent_id), publicId = string(value.activation_id);
  if (!task || !publicId) return;
  const instance = string(value.instance_id), conversation = string(value.child_conversation_id);
  const nativeId = string(value.native_activation_id);
  const reason = value.reason === 'user_input' ? 'tools:wait.user_input'
    : value.reason === 'wait_expired' ? value.status === 'running' ? 'tools:wait.still-running' : 'tools:wait.timed_out' : undefined;
  const jobs = Array.isArray(value.background_job_ids) ? value.background_job_ids.filter((id): id is string => typeof id === 'string') : [];
  return {
    unavailable: object(value.error)?.code === 'agent_unavailable',
    agentId: task, profile: string(value.profile), name: string(value.description), once: value.once === true,
    activation: instance && conversation && nativeId ? { instance, conversation, nativeId, task, publicId } : undefined,
    outcome: value.outcome === 'stopped' ? 'common:subagents.stopped'
      : value.outcome === 'pending_settlement' ? 'common:subagents.pending-settlement'
      : value.outcome === 'cancellation_requested' ? 'common:subagents.cancellation-requested' : undefined,
    reason, jobs, truncated: value.truncated === true, archive: string(value.runtime_archive), message: string(value.message_id),
    text: string(value.report) ?? string(value.error) ?? string(value.summary), ...states[string(value.status) ?? 'unknown'],
  };
}

/** Adapt recorded native ToolResult JSON, never text diagnostics or live Agent state.
 * A successful RPC is a receipt; it does not establish that the child succeeded. */
export function subagentToolDetails(tool: CardTool): AgentToolDetails {
  const input = parseModelToolCall(tool.state.arguments)?.arguments;
  const task = string(input?.task) ?? string(input?.message);
  const target = string(input?.agent_id);
  const details: AgentToolDetails = { target, task, items: [] };
  const body = tool.committed_result ?? (tool.state.type === 'settled' ? tool.state.result : undefined);
  if (body?.status.type !== 'success') return details;
  const result = body.content?.length === 1 ? body.content[0] : undefined;
  const value = result?.type === 'json' ? object(result.value) : undefined;
  if (!value) return details;
  details.target ??= string(value.agent_id);
  if (tool.tool_id === 'tool-agent__list' && Array.isArray(value.agents)) {
    details.count = value.agents.length;
    details.running = value.agents.filter(entry => object(entry)?.status === 'running').length;
    details.items = value.agents.flatMap(entry => activationReceipt(entry) ?? []);
  } else if (tool.tool_id?.startsWith('tool-agent__')) {
    const item = activationReceipt(value);
    if (item) details.items = [item];
  }
  return details;
}
