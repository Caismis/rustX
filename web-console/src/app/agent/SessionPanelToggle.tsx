/* Copyright (c) 2026 DeepSeek. MIT. Adapted from ui-session-panel SessionPanelToggle.tsx; see PROVENANCE.md. */
import { useId, useSyncExternalStore } from 'react';
import type { AppServerClient } from '../../client/app-server';
import { useTranslation } from '../../locale/react';
import { Button } from '../../presentation/primitives/Button';
import { Tooltip } from '../../presentation/primitives/Tooltip';
import { IconFlatListOutline16 } from '../../presentation/primitives/icons';
import { JobsRunningIndicator } from './BackgroundJobs';
import { SubagentsRunningIndicator } from './SessionPanelSubagents';
import { panelElementId, presentationOf, toggleElementId, useSessionPanelState } from './session-panel-state';

export function SessionPanelToggle({ client, sessionId }: { client: AppServerClient; sessionId: string }) {
  const tx = useTranslation();
  const state = useSessionPanelState();
  const dockableMap = useSyncExternalStore(state.dockable.subscribe, state.dockable.getSnapshot);
  const visibility = useSyncExternalStore(state.visibility.subscribe, state.visibility.getSnapshot);
  const dockable = dockableMap.get(sessionId);
  const available = dockable !== undefined;
  const open = available && presentationOf(dockable === true, visibility, sessionId) !== 'hidden';
  const label = available
    ? tx(open ? 'common:session-panel.toggle-hide' : 'common:session-panel.toggle-show')
    : tx('common:session-panel.toggle-unavailable');
  const nameId = useId();
  const indicatorsId = useId();

  return (
    <Tooltip label={label} side="bottom" delayMs={500}>
      <Button
        size="sm"
        id={toggleElementId(sessionId)}
        className="relative w-[28px] min-w-[28px] p-0 aria-expanded:[color:var(--dsw-alias-label-primary)] aria-expanded:bg-[var(--dsw-alias-button-ghost-bg-active)] aria-disabled:[color:var(--dsw-alias-label-disabled)] aria-disabled:cursor-not-allowed aria-disabled:hover:bg-transparent"
        aria-expanded={open}
        aria-controls={open ? panelElementId(sessionId) : undefined}
        aria-disabled={available ? undefined : true}
        aria-labelledby={`${nameId} ${indicatorsId}`}
        data-session-panel-toggle=""
        onClick={() => { state.toggle(sessionId); }}
      >
        <IconFlatListOutline16 size={16} />
        <span id={nameId} className="absolute overflow-hidden w-[1px] h-[1px] m-[-1px] p-0 border-0 whitespace-nowrap [clip-path:inset(50%)]">{tx('common:session-panel.name')}</span>
        <span id={indicatorsId} className="[&>*]:absolute [&>*]:top-[5px] [&>*]:right-[5px] [&>*]:box-border [&>*]:rounded-full [&>*]:pointer-events-none [&>*]:[box-shadow:0_0_0_1.5px_var(--dsw-alias-bg-base)]">
          <JobsRunningIndicator client={client} sessionId={sessionId} panelShown={open} />
          <SubagentsRunningIndicator sessionId={sessionId} panelShown={open} />
        </span>
      </Button>
    </Tooltip>
  );
}
