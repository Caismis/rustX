import { appMime } from './mcp-app-bridge';
import { McpTools, McpCall } from './McpCall';
import { McpIcon } from '../resources/mcp/McpIcon';
import { useContext, type ReactNode } from 'react';
import { useTranslation } from '../../locale/react';
import { jobStateLabel } from '../../bindings/status-labels';
import { outputErrorText } from '../../bindings/jobs';
import { GoalActivity, goalActivityLabel } from './GoalActivity';
import { LinkedJob } from './LinkedJob';
import { readImageName, toolCard, toolState, type CardTool } from '../../bindings/tools';
import { askUserRecord, askUserRow } from '../../bindings/ask-user';
import { questionPanelKey, useQuestionPanels } from './QuestionPanels';
import { AgentConversationContext } from './subagent-context';
import { QuestionRow } from '../../presentation/agent/QuestionRow';
import { PresentRow } from '../../presentation/agent/PresentRow';
import { presentRow } from '../../bindings/present';
import { recordedToolDetails, todoDetails } from '../../bindings/recorded-tool-details';
import { IconChecklistOutline14 } from '../../presentation/primitives/icons';
import { ToolCard } from '../../presentation/agent/ToolCard';
import { ToolFileLinks } from '../workbench-previews';
import { FileLinks } from '../../presentation/markdown/FileLinks';
import { ToolArtifacts } from '../components/Artifact';
import { DomainActivity, domainActivity } from './DomainActivity';

/** Shared presentation receives only the native facts needed by a card. */
export function ToolPresentation({ tool, occurrence, childSequence, inspect, disclosure, onExpand, placeholder, panelId, titleOverride, sourceName, icon }: {
  tool: CardTool; childSequence?: number; occurrence?: import('../../../../protocol/app-server/v106').RuntimeClientToolOccurrence; inspect?: () => Promise<void>; disclosure?: { open: boolean; toggle: () => void };
  onExpand?: () => void; placeholder?: ReactNode; panelId: string; titleOverride?: string; sourceName?: string; icon?: ReactNode;
}) {
  const tx = useTranslation(), openFile = useContext(FileLinks), openToolFile = useContext(ToolFileLinks);
  const panels = useQuestionPanels(), agent = useContext(AgentConversationContext);
  const catalog = useContext(McpTools);
  const goal = goalActivityLabel(tx, tool);
  if (goal !== undefined) return <GoalActivity inspect={inspect} tool={tool} label={goal}/>;
  if (domainActivity(tool)) return <DomainActivity tool={tool} inspect={inspect}/>;
  if (tool.tool_id === 'tool-ask-user') {
    const record = askUserRecord(tool), question = askUserRow(tool, record);
    if (question) {
      const panelKey = questionPanelKey(agent?.child_conversation_id ?? panels?.conversation, 'call', tool.call_id ?? panelId);
      const panelAction = record && panels ? { label: tx('tools:ask.review'), open: () => panels.show(panelId, record) }
        : question.verdict === 'waiting' && panels?.canReveal(panelKey) ? { label: tx('tools:ask.reopen'), open: () => { panels.reveal(panelKey); } } : undefined;
      return <QuestionRow inspect={inspect} row={question} panelAction={panelAction} disclosure={disclosure}/>;
    }
  }
  if (tool.tool_id === 'tool-present') return <PresentRow inspect={inspect} row={presentRow(tool)}/>;
  const body = tool.committed_result ?? (tool.state.type === 'settled' ? tool.state.result : undefined);
  const identity = tool.tool_id ? catalog.get(tool.tool_id) : undefined;
  const mcp = tool.tool_id?.startsWith('mcp:sha256:') && !sourceName?.startsWith('python:');
  const server = identity?.server ?? (mcp ? sourceName : undefined);
  if (server || (mcp && body?.artifacts?.some(file => file.mime_type === appMime))) {
    const name = identity?.name ?? tool.name;
    const state = toolState(tool, body?.status.type);
    const status = body?.status.type === 'timed_out' ? tx('tools:code-mode.timed-out')
      : body?.status.type === 'denied' ? tx('tools:code-mode.denied') : tx(`common:state.${state}`);
    return <ToolCard disclosure={disclosure} onExpand={onExpand} inspect={inspect}
      tool={{ id: tool.call_id ?? undefined, state, nativeName: tool.name, variant: 'generic', icon: icon ?? <McpIcon size={14}/>, title: name,
        summary: !server ? status : sourceName ? server : `${server} · ${status}`, artifacts: body && <ToolArtifacts result={{ ...body, artifacts: body.artifacts?.filter(file => file.mime_type !== appMime) }}/> }}
      body={<McpCall argumentView={placeholder} server={server} name={name} raw={tool.state.arguments} result={body}
        status={status} progress={!body && tool.state.type === 'running' ? tool.state.progress : undefined}/>}/>;
  }
  const view = toolCard(tool);
  const snapshot = tool.tool_id === 'tool-todo-write' ? body?.todo_effects?.[0]?.snapshot : undefined;
  const details = view.state === 'success' && body?.status.type === 'success'
    ? snapshot ? todoDetails(snapshot, tx) : recordedToolDetails(tool.tool_id, body.content, tx) : undefined;
  const readImage = view.variant === 'image';
  const imageName = readImageName(view.path);
  const title = readImage ? tx('tools:tool-card.read-image') : tool.tool_id === 'tool-todo-write' ? tx('tools:todo.title') : titleOverride ?? view.title;
  const fileTool = view.variant === 'image' || view.variant === 'read' || view.variant === 'write' || view.variant === 'edit';
  const file = fileTool && view.path && !['failure', 'cancelled', 'uncertain'].includes(view.state)
    ? { path: view.path, line: view.filePathLine } : undefined;
  const openPath = file && (occurrence && openToolFile ? () => openToolFile(file, { occurrence, child_sequence: childSequence, agent_id: agent?.agent_id })
    : openFile && (() => openFile(file)));
  const summary = readImage && view.path === view.summary ? imageName ?? view.summary
    : childSequence != null && view.variant === 'bash' && !view.summary ? view.input?.split('\n', 1)[0] ?? '' : view.summary;
  return <ToolCard disclosure={disclosure}
    onExpand={onExpand} onOpenPath={openPath}
    body={placeholder}
    inspect={inspect}
    tool={{ ...view, title, icon,
      launch: view.launch?.outputError ? { ...view.launch, outputError: outputErrorText(tx, view.launch.outputError), truncated: view.launch.truncated && !!view.launch.output } : view.launch,
      jobStatus: view.launch && tx('tools:job.at-launch', { p0: jobStateLabel(tx, view.launch.state) }), ...(tool.tool_id === 'tool-todo-write' ? { icon: <IconChecklistOutline14/> } : {}),
      details, summary: details?.summary ?? details?.empty ?? summary,
      jobControls: view.jobId && <LinkedJob jobId={view.jobId}/>,
      artifacts: body && <ToolArtifacts result={body} imageName={view.imageResult ? imageName ?? title : undefined}/> }}/>;
}
