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
  target: SettingsTarget; host?: ProductHostWorkspaces; open: (target: SettingsTarget) => void;
} | null>(null);

export function PageScopeToolbar({ userLabel, disabled }: { userLabel?: string; disabled?: boolean }) {
  const nav = useContext(ScopeNavContext);
  if (!nav) return null;
  return <ScopeToolbar target={nav.target} host={nav.host} onSelect={nav.open} userLabel={userLabel} disabled={disabled} />;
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

export function ScopeToolbar({ target, host, onSelect, userLabel, disabled = false }: {
  target: SettingsTarget; userLabel?: string; disabled?: boolean;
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
  const pickWorkspace = (workspace: ProductHostWorkspace) => {
    setOpen(false);
    if (`workspace:${workspace.id}` !== settingsTargetKey(target)) onSelect(workspaceSettingsTarget(workspace.id, workspace.displayName));
  };
  return (
    <div className={settingsPageShellCss.scopeBar}>
      <SegmentedControl size="sm" role="group" aria-label={tx('settings:catalog.scope')}>
        <SegmentedControlItem
          type="button"
          aria-pressed={workspaceActive}
          disabled={disabled || (!workspaceActive && workspaces.length === 0)}
          onClick={() => {
            const next = activeWorkspace ?? workspaces[0];
            if (!workspaceActive && next) onSelect(workspaceSettingsTarget(next.id, next.displayName));
          }}
        >
          {tx('settings:catalog.workspaces')}
        </SegmentedControlItem>
        <SegmentedControlItem
          type="button"
          aria-pressed={!workspaceActive}
          disabled={disabled}
          onClick={() => { if (workspaceActive) onSelect(userSettingsTarget); }}
        >
          {userLabel ?? tx('settings:catalog.user')}
        </SegmentedControlItem>
      </SegmentedControl>
      {workspaceActive && (
        <Menu
          open={open}
          onClose={() => setOpen(false)}
          autoFocus
          selectedId={settingsTargetKey(target)}
          anchor={
            <button
              type="button"
              className={settingsPageShellCss.scopeChooser}
              disabled={disabled}
              aria-haspopup="menu"
              aria-expanded={open}
              onClick={() => setOpen(value => !value)}
            >
              <IconFolderClose16 aria-hidden="true" className="shrink-0 text-muted-foreground" />
              <span className="truncate">{activeWorkspace?.displayName ?? target.displayName}</span>
              <IconChevronDownOutline14 aria-hidden="true" className="shrink-0 text-muted-foreground" />
            </button>
          }
          items={workspaces.map(workspace => ({
            id: `workspace:${workspace.id}`,
            label: workspace.displayName,
            icon: <IconFolderClose16 />,
          }))}
          onSelect={id => {
            const workspace = workspaces.find(row => `workspace:${row.id}` === id);
            if (workspace) pickWorkspace(workspace);
            else setOpen(false);
          }}
        />
      )}
    </div>
  );
}
