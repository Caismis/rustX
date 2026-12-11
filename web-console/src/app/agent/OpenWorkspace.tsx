/* Copyright (c) 2026 DeepSeek. MIT. Adapted from pinned Harness ui-open-in-app/OpenTargetButton.tsx; see PROVENANCE.md. */
import { useEffect, useRef, useState, useSyncExternalStore } from 'react';
import type { AppServerClient } from '../../client/app-server';
import type { WorkspaceAuthority } from '../../workspaces/authority';
import { WorkspaceHostError, type ProductHostWorkspaces } from '../../../shared/workspaces/host';
import { sameEndpoint } from '../../../shared/workspaces/endpoint';
import type { DesktopAppId, DesktopCatalog, DesktopTarget } from '../../../shared/workspaces/desktop';
import { useTranslation } from '../../locale/react';
import { message } from '../../locale/translation';
import { useToastNotice } from '../../locale/use-toast-notice';
import { Toast } from '../../presentation/primitives/Toast';
import { Menu } from '../../presentation/primitives/Menu';
import { IconChevronDownOutline14, IconFolderOpenOutline16, IconWarningOutline16 } from '../../presentation/primitives/icons';

export function OpenWorkspace(props: { client: AppServerClient; host: ProductHostWorkspaces; authority: WorkspaceAuthority; target: DesktopTarget; disabled: boolean }) {
  const revision = useSyncExternalStore(props.authority.subscribe, props.authority.getRevision);
  const state = props.client.getSnapshot();
  return <WorkspaceAction key={JSON.stringify([revision, state.generation, state.authorityRevision, props.target])} {...props}/>;
}
function WorkspaceAction({ client, host, authority, target, disabled }: Parameters<typeof OpenWorkspace>[0]) {
  const tx = useTranslation();
  const [catalog, setCatalog] = useState<DesktopCatalog>();
  const [menu, setMenu] = useState(false);
  const [phase, setPhase] = useState<'idle' | 'loading' | 'launching'>('idle');
  const [notice, setNotice] = useToastNotice();
  const live = useRef(true), pending = useRef(false);
  useEffect(() => { live.current = true; return () => { live.current = false; }; }, []);
  const perform = async (application?: DesktopAppId, menuOnly = false, refresh = false) => {
    if (pending.current || disabled) return;
    pending.current = true;
    const before = client.getSnapshot();
    const observation = authority.capture();
    const current = () => live.current && observation?.current() && before.generation === client.getSnapshot().generation
      && before.authorityRevision === client.getSnapshot().authorityRevision;
    setPhase('loading'); setNotice('');
    try {
      if (!host.desktopCatalog || !host.openWorkspace || !observation || !before.endpoint || !sameEndpoint(before.endpoint, observation.scope.endpoint)) {
        setCatalog({ available: false, reason: 'mapping' }); setPhase('idle'); setNotice(message('agent:desktop.mapping')); return;
      }
      const apps = await host.desktopCatalog(observation.scope, refresh);
      if (!current()) return;
      setCatalog(apps);
      if (!apps.available) {
        setNotice(message(apps.reason === 'mapping' ? 'agent:desktop.mapping' : apps.reason === 'headless' ? 'agent:desktop.headless'
          : apps.reason === 'platform' ? 'agent:desktop.platform' : 'agent:desktop.applications'));
        return;
      }
      if (menuOnly) { setMenu(true); setPhase('idle'); return; }
      const selected = apps.applications.find(app => app.id === application) ?? (application ? undefined : apps.applications[0]);
      if (!selected) throw new Error('Desktop application is no longer available');
      setPhase('launching');
      await host.openWorkspace(observation.scope, target, selected.id);
    } catch (cause) {
      if (current()) setNotice(cause instanceof WorkspaceHostError && cause.uncertain ? message('agent:desktop.uncertain')
        : message('agent:desktop.failed', { detail: String(cause) }));
    } finally { pending.current = false; if (current()) setPhase('idle'); }
  };
  const busy = phase === 'loading' || phase === 'launching';
  const unavailable = catalog && !catalog.available ? catalog.reason : undefined;
  const label = phase === 'loading' ? tx('agent:desktop.loading') : phase === 'launching' ? tx('agent:desktop.launching') : tx('agent:desktop.open');
  return <div className="flex items-center min-w-0">
    <Menu className="inline-flex flex-none self-center" open={menu} onClose={() => setMenu(false)} align="end" dense autoFocus
      anchor={<div className="group/split inline-flex items-stretch box-border h-[24px] overflow-hidden [border:0.5px_solid_var(--dsw-alias-border-l4)] rounded-[var(--dsw-radius-sm)] [font-family:var(--dsw-font-family)]" data-state={busy ? 'busy' : 'idle'}>
        <button type="button" className="inline-flex items-center justify-center border-0 bg-none [color:var(--dsw-alias-label-primary)] text-[11px] leading-[16px] whitespace-nowrap cursor-pointer focus-visible:bg-[var(--dsw-alias-interactive-bg-hover)] hover:not-disabled:bg-[var(--dsw-alias-interactive-bg-hover)] disabled:cursor-default disabled:opacity-40 group-data-[state=busy]/split:cursor-default gap-[4px] px-[5px] py-[3px]" disabled={disabled} aria-disabled={disabled || busy} aria-label={label} title={tx('agent:desktop.host')} onClick={() => void perform(undefined, false, !!unavailable)}><IconFolderOpenOutline16 size={13}/></button>
        <button type="button" className="inline-flex items-center justify-center border-0 bg-none text-[11px] leading-[16px] whitespace-nowrap cursor-pointer focus-visible:bg-[var(--dsw-alias-interactive-bg-hover)] hover:not-disabled:bg-[var(--dsw-alias-interactive-bg-hover)] disabled:cursor-default disabled:opacity-40 group-data-[state=busy]/split:cursor-default pt-[3px] pr-[4px] pb-[3px] pl-[3px] [border-left:0.5px_solid_var(--dsw-alias-border-l4)] [color:var(--dsw-alias-label-secondary)]" disabled={disabled} aria-disabled={disabled || busy} aria-label={tx('agent:desktop.choose')} aria-haspopup="menu" aria-expanded={menu}
          onClick={() => menu ? setMenu(false) : void perform(undefined, true, !!unavailable)}><IconChevronDownOutline14 size={10}/></button>
      </div>}
      items={catalog?.available ? [...catalog.applications.map(app => ({ id: app.id, label: app.id === 'files' ? tx('agent:desktop.files') : app.label })), { id: 'refresh', label: tx('agent:desktop.retry') }] : []}
      onSelect={id => { setMenu(false); if (id === 'refresh') void perform(undefined, true, true); else void perform(id as DesktopAppId); }}/>
    {notice && <Toast key={notice.sequence} text={notice.text} icon={<IconWarningOutline16/>} onDone={() => setNotice('')}/>}
  </div>;
}
