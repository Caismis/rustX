import { useContext, type ReactNode } from 'react';
import { useTranslation } from '../../locale/react';
import { jobStateLabel } from '../../bindings/status-labels';
import { GoalActivity, goalActivityLabel } from './GoalActivity';
import { LinkedJob } from './LinkedJob';
import { readImageName, toolCard, type CardTool } from '../../bindings/tools';
import { askUserRecord, askUserRow } from '../../bindings/ask-user';
import { questionPanelKey, useQuestionPanels } from './QuestionPanels';
import { AgentConversationContext } from './subagent-context';
import { QuestionRow } from '../../presentation/agent/QuestionRow';
import { PresentRow } from '../../presentation/agent/PresentRow';
import { presentRow } from '../../bindings/present';
import { recordedToolDetails, todoDetails } from '../../bindings/recorded-tool-details';
import { IconChecklistOutline14 } from '../../presentation/primitives/icons';
import { ToolCard } from '../../presentation/agent/ToolCard';
import { FileLinks } from '../../presentation/markdown/FileLinks';
import { ToolArtifacts } from '../components/Artifact';
import { DomainActivity, domainActivity } from './DomainActivity';

/** Shared presentation receives only the native facts needed by a card. */
export function ToolPresentation({ tool, inspect, disclosure, onExpand, placeholder, panelId, titleOverride, icon }: {
  tool: CardTool; inspect?: () => Promise<void>; disclosure?: { open: boolean; toggle: () => void };
  onExpand?: () => void; placeholder?: ReactNode; panelId: string; titleOverride?: string; icon?: ReactNode;
}) {
  const tx = useTranslation(), openFile = useContext(FileLinks);
  const panels = useQuestionPanels(), agent = useContext(AgentConversationContext);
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
  // Lifecycle only. The committed Tool message owns download and preview links.
  if (tool.tool_id === 'tool-present') return <PresentRow inspect={inspect} row={presentRow(tool)}/>;
  const body = tool.committed_result ?? (tool.state.type === 'settled' ? tool.state.result : undefined);
  const view = toolCard(tool);
  const snapshot = tool.tool_id === 'tool-todo-write' ? body?.todo_effects?.[0]?.snapshot : undefined;
  const details = view.state === 'success' && body?.status.type === 'success'
    ? snapshot ? todoDetails(snapshot, tx) : recordedToolDetails(tool.tool_id, body.content, tx) : undefined;
  const readImage = view.variant === 'image';
  const imageName = readImageName(view.path);
  const title = readImage ? tx('tools:tool-card.read-image') : tool.tool_id === 'tool-todo-write' ? tx('tools:todo.title') : titleOverride ?? view.title;
  const fileTool = view.variant === 'image' || view.variant === 'read' || view.variant === 'write' || view.variant === 'edit';
  const openPath = fileTool && openFile && view.path && !['failure', 'cancelled', 'uncertain'].includes(view.state)
    ? () => openFile(view.filePathLine !== undefined ? { path: view.path!, line: view.filePathLine } : { path: view.path! })
    : undefined;
  const summary = readImage && view.path === view.summary ? imageName ?? view.summary : view.summary;
  return <ToolCard disclosure={disclosure}
    onExpand={onExpand} onOpenPath={openPath}
    body={placeholder}
    inspect={inspect}
    tool={{ ...view, title, icon, jobStatus: view.launch && jobStateLabel(tx, view.launch.state), ...(tool.tool_id === 'tool-todo-write' ? { icon: <IconChecklistOutline14/> } : {}),
      details, summary: details?.summary ?? details?.empty ?? summary,
      artifacts: <>{view.jobId && <LinkedJob jobId={view.jobId}/>}{body && <ToolArtifacts result={body} imageName={view.imageResult ? imageName ?? title : undefined}/>}</> }}/>;
}
