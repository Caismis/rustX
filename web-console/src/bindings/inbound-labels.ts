import type { ProducerTrigger, RuntimeClientInboundReceipt, UserMessageBlock } from '../../../protocol/app-server/v106';
import type { Translate } from '../locale/translation';
import { backgroundNotice } from './jobs';

// Settlement can promote either a result or a steer to a new turn.
export function inboundDelivery(receipt?: RuntimeClientInboundReceipt | null) {
  if (!receipt) return undefined;
  if (receipt.followup) return 'queue';
  return receipt.trigger === 'actionable' ? 'steer' : 'inject';
}

export function triggerLabel(tx: Translate, trigger: ProducerTrigger): string {
  return tx(`inbound:${trigger}`);
}

export function sourceLabel(tx: Translate, message: Pick<UserMessageBlock, 'source' | 'id' | 'kind' | 'content'>, trigger?: ProducerTrigger): string {
  if (message.kind && typeof message.kind === 'object' && 'goal_continuation' in message.kind) return tx('agent:copy.goal-continuation');
  const source = message.source;
  if (source === 'human') return tx('agent:message.your-message');
  if (source === 'runtime') {
    if (trigger === 'scheduled_prompt') return triggerLabel(tx, trigger);
    const job = backgroundNotice(message);
    if (job) return tx('common:activity.job-label', { name: job.jobId });
  }
  if (typeof source === 'string') return tx(`agent:source.${source}`);
  if ('session' in source) return tx('inbound:session', { name: source.session.name });
  if ('agent' in source) return tx('agent:copy.agent-value', { p0: source.agent.agent_id });
  return source.extension.contributor;
}
