import { parseModelToolCall } from '../../../protocol/app-server/model-tool-call';
import type { CardTool } from './tools';
import type { TranslationKey } from '../locale/translation';

export interface AgentToolItem {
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
  inactive: { status: 'common:subagents.inactive', tone: 'warning' },
  admitting: { status: 'common:activity.admitting', tone: 'ongoing' },
  stopping: { status: 'common:activity.stopping', tone: 'warning' },
  unavailable: { status: 'common:activity.unavailable', tone: 'error' },
  completed: { status: 'common:state.succeeded', tone: 'done' },
  timed_out: { status: 'common:state.timed_out', tone: 'warning' },
  limit_exceeded: { status: 'tools:wait.limit-exceeded', tone: 'warning' },
  failed: { status: 'common:state.failed', tone: 'error' },
  cancelled: { status: 'common:state.cancelled', tone: 'warning' },
  running: { status: 'common:subagents.active', tone: 'ongoing' },
  interrupted: { status: 'common:state.interrupted', tone: 'warning' },
  stopped: { status: 'common:state.interrupted', tone: 'warning' },
  already_inactive: { status: 'common:subagents.inactive', tone: 'idle' },
  no_activation: { status: 'tools:wait.no_activation', tone: 'idle' },
};
/** Adapt recorded native ToolResult JSON, never text diagnostics or live Agent state.
 * A successful RPC is a receipt; it does not establish that the child succeeded. */
export function subagentToolDetails(tool: CardTool): AgentToolDetails {
  const input = parseModelToolCall(tool.state.arguments)?.arguments;
  const task = string(input?.description) ?? string(input?.prompt) ?? string(input?.message);
  const target = string(input?.agent_id);
  const details: AgentToolDetails = { target, task, items: [] };
  const body = tool.committed_result ?? (tool.state.type === 'settled' ? tool.state.result : undefined);
  if (body?.status.type !== 'success') return details;
  const result = body.content?.length === 1 ? body.content[0] : undefined;
  const value = result?.type === 'json' ? object(result.value) : undefined;
  if (!value) return details;
  details.target ??= string(value.agent_id);
  if (tool.tool_id === 'tool-list_agents' && Array.isArray(value.agents)) {
    details.count = value.agents.length;
    details.running = value.agents.filter(entry => object(entry)?.status === 'running').length;
    details.items = value.agents.flatMap(entry => {
      const agent = object(entry), agentId = string(agent?.agent_id);
      if (!agent || !agentId) return [];
      const last = agent.status === 'inactive' ? object(agent.last_result) : undefined;
      return [{ agentId, name: string(agent.description) ?? string(agent.agent), text: string(last?.summary),
        ...states[string(last?.status) ?? string(agent.status) ?? ''] }];
    });
  } else if (tool.tool_id === 'tool-subagent' && details.target) {
    details.items = [{ agentId: details.target, name: string(input?.description) ?? string(input?.agent), text: string(input?.prompt), status: 'common:subagents.started', tone: 'ongoing' }];
  } else if (tool.tool_id === 'tool-send_message' && details.target) {
    details.items = [{ agentId: details.target, text: task, status: 'common:subagents.accepted', tone: 'done' }];
  } else if (tool.tool_id === 'tool-wait_agent') {
    const reason = string(value.reason);
    if (reason === 'agent_completed' || reason === 'message' || reason === 'user_input' || reason === 'timed_out' || reason === 'no_activation') {
      const status = reason === 'agent_completed' ? states[string(value.status) ?? ''] : undefined;
      const continuing = reason === 'timed_out' && details.target && value.state === 'running';
      details.items = [{ agentId: details.target, text: [string(value.summary), string(value.result_path)].filter(Boolean).join('\n'),
        ...status, status: continuing ? 'tools:wait.still-running' : status?.status ?? `tools:wait.${reason}`, tone: status?.tone ?? (reason === 'timed_out' ? 'warning' : 'idle') }];
    }
  } else if (tool.tool_id === 'tool-interrupt_agent' && details.target) {
    details.items = [{ agentId: details.target, ...states[string(value.outcome) ?? ''], text: Array.isArray(value.background_job_ids) ? value.background_job_ids.filter(id => typeof id === 'string').join('\n') : undefined }];
  }
  return details;
}
