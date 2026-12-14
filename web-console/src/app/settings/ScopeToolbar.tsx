import { createContext, useContext, useEffect, useState } from 'react';
import type { ProductHostWorkspace, ProductHostWorkspaces } from '../../../shared/workspaces/host';
import { useTranslation } from '../../locale/react';
import { Button } from '@/components/ui/button';
import { SegmentedControl, SegmentedControlItem } from '@/components/ui/segmented-control';
import { Menu } from '../../presentation/primitives/Menu';
import { IconChevronDownOutline14, IconFolderClose16, IconRefreshOutline16 } from '../../presentation/primitives/icons';
import { useSelector } from '@xstate/react';
import { useSettingsActor } from './machines/react';
import { settingsTargetKey, userSettingsTarget, workspaceSettingsTarget, type SettingsTarget } from './projection';
import { settingsPageShellCss } from '../../presentation/settings/settingsPageShellCss';

export const ScopeNavContext = createContext<{
  target: SettingsTarget; lastWorkspaceId?: string; host?: ProductHostWorkspaces; open: (target: SettingsTarget) => void;
} | null>(null);

export function PageScopeToolbar({ userLabel, disabled }: { userLabel?: string; disabled?: boolean }) {
  const nav = useContext(ScopeNavContext);
  if (!nav) return null;
  return <ScopeToolbar target={nav.target} lastWorkspaceId={nav.lastWorkspaceId} host={nav.host} onSelect={nav.open} userLabel={userLabel} disabled={disabled} />;
}

export function PageRefreshButton({ disabled = false }: { disabled?: boolean }) {
  const tx = useTranslation();
  const actor = useSettingsActor();
  const busy = useSelector(actor, snapshot => snapshot.matches({ mutation: 'submitting' }));
  return (
    <Button
      type="button"
      variant="outline"
      size="icon"
      aria-label={tx('settings:settings.reload-configuration')}
      title={tx('settings:settings.reload-configuration')}
      disabled={disabled || busy}
      onClick={() => actor.send({ type: 'REFRESH' })}
    >
      <IconRefreshOutline16 aria-hidden="true" />
    </Button>
  );
}

export function ScopeToolbar({ target, lastWorkspaceId, host, onSelect, userLabel, disabled = false }: {
  target: SettingsTarget; lastWorkspaceId?: string; userLabel?: string; disabled?: boolean;
  host?: ProductHostWorkspaces; onSelect: (target: SettingsTarget) => void;
}) {
  const tx = useTranslation();
  const [open, setOpen] = useState(false);
  const [workspaces, setWorkspaces] = useState<ProductHostWorkspace[]>([]);
  useEffect(() => {
    if (!host) return;
    const abort = new AbortController();
    void host.listWorkspaces(abort.signal)
      .then(catalog => { if (!abort.signal.aborted) setWorkspaces(catalog.workspaces); })
      .catch(() => {});
    return () => abort.abort();
  }, [host]);
  const workspaceActive = target.kind === 'workspace';
  const activeWorkspace = workspaceActive ? workspaces.find(row => row.id === target.id) : undefined;
  const previous = workspaces.find(row => row.id === lastWorkspaceId);
  const choose = (workspace: ProductHostWorkspace) => onSelect(workspaceSettingsTarget(workspace.id, workspace.displayName));
  const picker = (anchor: React.ReactNode) => (
    <Menu open={open} onClose={() => setOpen(false)} autoFocus selectedId={settingsTargetKey(target)}
      anchor={anchor}
      items={workspaces.map(row => ({ id: `workspace:${row.id}`, label: row.displayName, icon: <IconFolderClose16 /> }))}
      onSelect={id => {
        setOpen(false);
        const workspace = workspaces.find(row => `workspace:${row.id}` === id);
        if (workspace && id !== settingsTargetKey(target)) choose(workspace);
      }} />
  );
  const workspacesButton = (
    <SegmentedControlItem type="button" aria-pressed={workspaceActive}
      disabled={disabled || (!workspaceActive && !workspaces.length)}
      aria-haspopup={!workspaceActive && !previous ? 'menu' : undefined}
      aria-expanded={!workspaceActive && !previous ? open : undefined}
      onClick={() => {
        if (workspaceActive) return;
        if (previous) choose(previous);
        else setOpen(value => !value);
      }}>
      {tx('settings:catalog.workspaces')}
    </SegmentedControlItem>
  );
  return (
    <div className={settingsPageShellCss.scopeBar}>
      <SegmentedControl size="sm" role="group" aria-label={tx('settings:catalog.scope')}>
        {workspaceActive || previous ? workspacesButton : picker(workspacesButton)}
        <SegmentedControlItem
          type="button"
          aria-pressed={!workspaceActive}
          disabled={disabled}
          onClick={() => { if (workspaceActive) onSelect(userSettingsTarget); }}
        >
          {userLabel ?? tx('settings:catalog.user')}
        </SegmentedControlItem>
      </SegmentedControl>
      {workspaceActive && picker(
        <button type="button" className={settingsPageShellCss.scopeChooser} disabled={disabled}
          aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen(value => !value)}>
          <IconFolderClose16 aria-hidden="true" className="shrink-0 text-muted-foreground" />
          <span className="truncate">{activeWorkspace?.displayName ?? target.displayName}</span>
          <IconChevronDownOutline14 aria-hidden="true" className="shrink-0 text-muted-foreground" />
        </button>
      )}
    </div>
  );
}
