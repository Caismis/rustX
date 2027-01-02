import type { WorkflowInstanceView, WorkflowRunView, WorkflowRunId } from '../../../protocol/app-server/v109';

export function workflowKey({ conversation_id, origin, invocation }: WorkflowRunId) {
  if (origin.type === 'scheduled') return JSON.stringify([conversation_id, ['scheduled', origin.start_id], invocation]);
  const occurrence = origin.type === 'tool' ? origin.occurrence : origin.parent;
  const source: (string | number)[] = [origin.type, origin.attempt_id];
  if (occurrence) source.push(occurrence.assistant_message_id, occurrence.block_index);
  if (origin.type === 'programmatic') source.push(origin.child_sequence);
  return JSON.stringify([conversation_id, source, invocation]);
}

/** Navigation references, not durable Agent owners or locally opened views. */
export interface WorkflowChild {
  agentId: string;
  activationId: string;
  title: string;
  workflowId: string;
  runKey: string;
  instance: WorkflowInstanceView;
}

/** Count actual admitted children once, in native run/node order. */
export function workflowChildren(runs: readonly WorkflowRunView[] | undefined, conversationId: string | undefined): WorkflowChild[] {
  const children: WorkflowChild[] = [], seen = new Set<string>();
  for (const run of runs ?? []) {
    if (run.id.conversation_id !== conversationId) continue;
    for (const instance of run.instances) {
      if (instance.kind !== 'agent' || !instance.node || !instance.child || !instance.child_agent_id || instance.state.type === 'pending') continue;
      const key = JSON.stringify([instance.child_agent_id, instance.child]);
      if (seen.has(key)) continue;
      seen.add(key);
      children.push({ agentId: instance.child_agent_id, activationId: instance.child, title: instance.node,
        workflowId: run.workflow_id, runKey: workflowKey(run.id), instance });
    }
  }
  return children;
}
