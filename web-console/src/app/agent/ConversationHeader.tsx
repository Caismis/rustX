import { useToastNotice } from '../../locale/use-toast-notice';
import { Toast } from '../../presentation/primitives/Toast';
import { IconWarningOutline16 } from '../../presentation/primitives/icons';
import { actionError } from '../../bindings/action-error';
import { SessionTasks } from '../scheduler/SessionTasks';
import { SubagentHeader } from './Subagents';
import { PeerDetails } from './PeerSession';
import { SessionPanelToggle } from './SessionPanelToggle';
import { useSubagents } from './subagent-context';
import { useConversationPreferences } from '../conversation-preferences';
import { OpenWorkspace } from './OpenWorkspace';
import type { ProductHostWorkspaces } from '../../../shared/workspaces/host';
import type { WorkspaceAuthority } from '../../workspaces/authority';
import { useTranslation } from '../../locale/react';
import { useRef, useState, type ReactNode } from 'react';
import type { AppServerClient } from '../../client/app-server';
import type { SessionSummary, SessionView } from '../../client/contracts';
import type { SourceTarget } from '../../../../protocol/app-server/v108';
import { useClientSelector } from '../../client/selectors';
import { Menu } from '../../presentation/primitives/Menu';
import { Button } from '@/components/ui/button';
import { IconEllipsisOutline16, IconDownloadOutline16, IconForkOutline16 } from '../../presentation/primitives/icons';
import { navigateTabs } from '../../presentation/primitives/tabs';
import { canActivateHistory, lineageSwitchSafe } from '../../bindings/projection';
import { sessionDisplayTitle } from '../../bindings/session-title';
import { SessionConfiguration } from '../SessionConfiguration';
import { conversationCss } from '../../presentation/agent/conversationCss';
export function ConversationHeader({ openFleets, host, authority, client, sessionId, summary, view, authorityRevision, connected, attached, commandOpen, invokeCommand, openOwningSettings, conversationMode, setConversationMode, settingsFeedback, previewToggle }: {
  openFleets: () => void;
  host: ProductHostWorkspaces; authority: WorkspaceAuthority; settingsFeedback?: ReactNode; previewToggle?: ReactNode; client: AppServerClient; sessionId?: string; summary?: SessionSummary; view?: SessionView; authorityRevision?: number; connected: boolean; attached: boolean; commandOpen: boolean;
  invokeCommand: (request: { id: 'tree' }) => void;
  openOwningSettings: (owner: SourceTarget) => void; conversationMode: 'chat' | 'trajectory'; setConversationMode: (mode: 'chat' | 'trajectory') => void;
}) {
  const tx = useTranslation();
  const [displayPreferences] = useConversationPreferences();
  const subagents = useSubagents();
  const owner = JSON.stringify([client.getSnapshot().generation, sessionId]);
  const [failure, setFailure] = useToastNotice(owner);
  const error = failure?.text;
  const exportSession = () => { if (!sessionId) return; setFailure(''); void client.exportSession(sessionId).catch(cause => setFailure(actionError(cause))); };
  return <header className={`${conversationCss.header} ${!sessionId ? conversationCss.headerBlank : ""}`}>
      <div className={conversationCss.titleRow}>
        {sessionId && <div className={conversationCss.titleCluster}>
          <SubagentHeader title={sessionDisplayTitle(tx, summary ?? { id: sessionId })}/>
        </div>}
        <div className={conversationCss.headerUtilities}>
          {sessionId && !subagents?.selected && <SessionPanelToggle client={client} sessionId={sessionId}/>}
          {sessionId && summary && !subagents?.selected && <SessionTasks key={`${authorityRevision}:${sessionId}`} client={client} sessionId={sessionId} nodeId={view?.nodeId ?? summary.active_node} disabled={!connected || !!view?.deleting}/>}
          {subagents?.selected && <div id="subagent-header-actions"/>}
          {sessionId && summary && <OpenWorkspace client={client} host={host} authority={authority} target={{ session_id: sessionId, active_node: summary.active_node }} disabled={!connected || !!view?.deleting}/>}
          {sessionId && !subagents?.selected && <SessionActions key={sessionId} openFleets={openFleets} client={client} sessionId={sessionId} connected={connected} attached={attached} commandOpen={commandOpen} tree={() => invokeCommand({ id: 'tree' })} exportSession={exportSession}/>}
        </div>
        <div className={conversationCss.headerCorner}>{previewToggle}</div>
      </div>
      {view && !subagents?.selected && <SessionConfiguration key={`${authorityRevision}:${view.id}`} client={client} view={view} openOwningSettings={openOwningSettings} />}
      {settingsFeedback}
      {sessionId && displayPreferences.codingView && <div className={conversationCss.tabs} role="tablist" aria-label={tx('agent:conversation-header.conversation-view')} onKeyDown={navigateTabs}>{(['chat', 'trajectory'] as const).map(mode => <button type="button" className={`${conversationCss.tab} ${conversationMode === mode ? conversationCss.tabActive : ""}`} key={mode} role="tab" id={`view-tab-${mode}`} aria-controls="conversation-view" tabIndex={conversationMode === mode ? 0 : -1} aria-selected={conversationMode === mode} onClick={() => setConversationMode(mode)}>{mode === 'chat' ? tx('agent:conversation-header.chat') : tx('agent:conversation-header.trajectory')}</button>)}</div>}
      {error && <Toast key={failure?.sequence} text={error} holdMs={6000} icon={<IconWarningOutline16/>} onDone={() => setFailure('')}/>}
      </header>;
}
function SessionActions({ openFleets, client, sessionId, connected, attached, commandOpen, tree, exportSession }: {
  client: AppServerClient; sessionId: string; connected: boolean; attached: boolean; commandOpen: boolean;
  openFleets: () => void;
  tree: () => void; exportSession: () => void;
}) {
  const tx = useTranslation();
  const trigger = useRef<HTMLButtonElement>(null);
  const [details, setDetails] = useState(false);
  const [sessionMenuOpen, setSessionMenuOpen] = useState(false);
  const safe = useClientSelector(client, state => attached ? lineageSwitchSafe(state.views[sessionId]) : connected && canActivateHistory(state.views[sessionId]));
  return <>
    {details && <PeerDetails client={client} sessionId={sessionId} onClose={() => setDetails(false)} finalFocus={() => trigger.current ?? false}/>}
    <Menu open={sessionMenuOpen} onClose={() => setSessionMenuOpen(false)} align="end" dense autoFocus
          anchor={<Button ref={trigger} variant="ghost" size="sm" className={conversationCss.iconButton} aria-label={tx('agent:conversation-header.session-actions')} aria-haspopup="menu" aria-expanded={sessionMenuOpen} onClick={() => setSessionMenuOpen(value => !value)}><IconEllipsisOutline16 /></Button>}
          items={[{ id: 'details', label: tx('inbound:details'), disabled: !connected }, { id: 'fleets', label: tx('sidebar:navigation.fleets') }, { id: 'export', label: tx('agent:conversation-header.export'), icon: <IconDownloadOutline16/>, disabled: !connected }, { id: 'tree', label: tx('agent:conversation-header.session-tree'), icon: <IconForkOutline16/>, disabled: commandOpen || !safe }]}
          onSelect={id => { setSessionMenuOpen(false); if (id === 'details') setDetails(true); else if (id === 'fleets') openFleets(); else if (id === 'tree') tree(); else if (id === 'export') exportSession(); }} />
  </>;
}
