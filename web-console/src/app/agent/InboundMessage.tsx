import { blockCss } from '../../presentation/agent/blockCss';
import {isPlainMessageKind} from '../../../../protocol/app-server/message-kind';
import { useState } from 'react';
import type { MessageBlock } from '../../../../protocol/app-server/v101';
import { useTranslation } from '../../locale/react';
import { DisclosureRow } from '../../presentation/primitives/DisclosureRow';
import { IconAgentPresetOutline16, IconApiOutline14 } from '../../presentation/primitives/icons';
import { Content } from './Message';
import { useSubagents } from './subagent-context';
import { toolCss } from '../../presentation/agent/toolCss';
import { backgroundNotice } from '../../bindings/jobs';
import { JobResultDetails } from './JobResultDetails';
import { jobStateLabel } from '../../bindings/status-labels';

/** Chat styling only: a child's direct parent speaks through the ordinary user
 * seat. Canonical source and provider role remain unchanged. */
export const isUserBubble = (message: MessageBlock, parentAgentId?: string): message is Extract<MessageBlock, { role: 'user' }> => message.role === 'user' && isPlainMessageKind(message.kind)
  && (message.source === 'human' || parentAgentId !== undefined && typeof message.source === 'object' && 'agent' in message.source && message.source.agent.agent_id === parentAgentId);
/** Provider role describes model input; canonical source describes who spoke. */
export function InboundMessage({ message }: { message: Extract<MessageBlock, { role: 'user' }> }) {
  const tx = useTranslation(), [expanded, setExpanded] = useState(false), scope = useSubagents();
  const notice = backgroundNotice(message);
  if (notice) return <div className="min-w-0 text-muted-foreground" data-inbound-source="job">
    <DisclosureRow icon={<IconApiOutline14/>} title={tx('common:activity.background-ended')} open={expanded} expandable expandOnRowClick keepContentWhenOpen onToggle={() => setExpanded(value => !value)} collapsedContent={<><span className={blockCss.separator}/><span className={toolCss.summary}>{notice.tool} · {jobStateLabel(tx, notice.state)}</span></>}>
      <JobResultDetails items={[notice]}/><Content messageId={message.id} blocks={message.content.slice(1)} markdown/>
    </DisclosureRow>
  </div>;
  const agentId = typeof message.source === 'object' && 'agent' in message.source ? message.source.agent.agent_id : undefined;
  const agent = scope?.agents.find(agent => agent.agent_id === agentId);
  const title = agentId ? tx('common:subagents.message', { name: agent?.title ?? tx('common:subagents.list') }) : tx('agent:message.context');
  const text = message.content.flatMap(block => block.type === 'text' ? [block.text] : []).join('\n');
  return <div className="min-w-0 text-muted-foreground" data-inbound-source={agentId ? 'agent' : 'context'}>
    <DisclosureRow icon={<IconAgentPresetOutline16 size={14}/>} title={title} open={expanded} expandable expandOnRowClick keepContentWhenOpen onToggle={() => setExpanded(value => !value)} collapsedContent={<><span className={blockCss.separator}/><span className={toolCss.summary}>{text}</span></>}>
      <div className={blockCss.panel}><Content messageId={message.id} blocks={message.content} markdown/></div>
    </DisclosureRow>
  </div>;
}
