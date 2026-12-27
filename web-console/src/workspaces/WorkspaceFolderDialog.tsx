import { useEffect, useRef, useState } from 'react';
import { useTranslation } from '../locale/react';
import { Button } from '@/components/ui/button';
import { Input } from '../presentation/primitives/Input';
import { Modal } from '../presentation/primitives/Modal';
import { IconFolderClose16 } from '../presentation/primitives/icons';
import { WorkspaceHostError, WorkspaceRegisteredElsewhere, type WorkspaceParent, type ClientDirectory, type ProductHostWorkspaces, type WorkspaceAuthorityScope } from '../../shared/workspaces/host';

const errors = {
  changed: 'workspace:folder-browser.changed',
  invalid: 'workspace:folder-browser.invalid',
  'not-found': 'workspace:folder-browser.not-found',
  'not-a-directory': 'workspace:folder-browser.not-a-directory',
  'already-exists': 'workspace:folder-browser.already-exists',
  'permission-denied': 'workspace:folder-browser.permission-denied',
  busy: 'workspace:folder-browser.busy',
  cancelled: 'workspace:folder-browser.cancelled',
  authority_replaced: 'workspace:folder-browser.authority-replaced',
} as const;

export function workspaceFolderErrorKey(kind?: string) {
  return kind && Object.hasOwn(errors, kind) ? errors[kind as keyof typeof errors] : 'workspace:folder-browser.unavailable';
}

function childPath(parent: string, name: string) {
  return parent.endsWith('/') ? parent + name : `${parent}/${name}`;
}

export function WorkspaceFolderDialog({ host, scope, close, added, chooseParent }: {
  host: ProductHostWorkspaces;
  scope: WorkspaceAuthorityScope;
  close: () => void;
  chooseParent?: (folder: WorkspaceParent) => void;
  added: (id: string, signal: AbortSignal) => Promise<boolean>;
}) {
  const tx = useTranslation();
  const request = useRef<AbortController | undefined>(undefined);
  const [page, setPage] = useState<{ directory: ClientDirectory; query: string; cursor?: string }>();
  const listing = page?.directory;
  const [path, setPath] = useState('');
  const [filter, setFilter] = useState('');
  const [hidden, setHidden] = useState(false);
  const [name, setName] = useState<string>();
  const [pending, setPending] = useState<'list' | 'mkdir' | 'add'>();
  const [failure, setFailure] = useState<unknown>();
  const [created, setCreated] = useState<string>();
  const [uncertain, setUncertain] = useState<string>();
  const [registered, setRegistered] = useState<string>();

  function run(kind: NonNullable<typeof pending>, operation: (signal: AbortSignal) => Promise<void>) {
    request.current?.abort();
    const controller = new AbortController();
    request.current = controller;
    setPending(kind);
    setFailure(undefined);
    void operation(controller.signal).catch(error => {
      if (!controller.signal.aborted) setFailure(error);
    }).finally(() => {
      if (request.current === controller && !controller.signal.aborted) setPending(undefined);
    });
  }

  function show(directory: ClientDirectory, query = '', cursor?: string) {
    setPage({ directory, query, cursor });
    setPath(directory.path);
    setFilter(query);
    setName(undefined);
    setCreated(undefined);
  }

  function loadHome() {
    setPage(undefined);
    run('list', async signal => {
      const { home, capabilities } = await host.workspaceBrowseInfo!(scope, signal);
      signal.throwIfAborted();
      if (!capabilities.includes('browse-directories')) throw new WorkspaceHostError('', 'unavailable');
      const directory = await host.listClientDirectory!(scope, home, undefined, signal);
      if (!signal.aborted) show(directory);
    });
  }

  useEffect(() => {
    loadHome();
    return () => request.current?.abort();
  }, [host, scope]);

  function navigate(target: string, query = '', cursor?: string) {
    run('list', async signal => {
      const directory = await host.listClientDirectory!(scope, target, query || undefined, signal, cursor);
      if (!signal.aborted) show(directory, query, cursor);
    });
  }

  function mkdir() {
    if (!listing || name === undefined || pending) return;
    if (!uncertain && (!name || name === '.' || name === '..' || /[/\0]/u.test(name))) {
      setFailure(new WorkspaceHostError('', 'invalid'));
      return;
    }
    const parent = listing.path;
    run('mkdir', async signal => {
      let target = uncertain;
      if (!target) {
        try {
          target = await host.createClientDirectory!(scope, parent, name, signal);
          signal.throwIfAborted();
          setCreated(target);
          setPath(target);
          setName(undefined);
        } catch (error) {
          signal.throwIfAborted();
          if (!(error instanceof WorkspaceHostError && error.uncertain)) throw error;
          target = childPath(parent, name);
          setUncertain(target);
        }
      }
      try {
        const directory = await host.listClientDirectory!(scope, target, undefined, signal);
        signal.throwIfAborted();
        setUncertain(undefined);
        show(directory);
      } catch (error) {
        signal.throwIfAborted();
        if (error instanceof WorkspaceHostError && error.kind === 'not-found') setUncertain(undefined);
        throw error;
      }
    });
  }

  function add() {
    if (!listing || listing.path !== path || pending) return;
    if (chooseParent) return chooseParent({ path: listing.path, identity: listing.identity });
    run('add', async signal => {
      const id = registered ?? await host.registerClientWorkspace!(scope, listing.path, undefined, signal);
      signal.throwIfAborted();
      setRegistered(id);
      const selected = await added(id, signal);
      signal.throwIfAborted();
      if (!selected) throw new WorkspaceHostError('', 'authority_replaced');
      close();
    });
  }

  const dismiss = () => { request.current?.abort(); close(); };
  const busy = pending === 'mkdir' || pending === 'add';
  const locked = busy || !!uncertain || !!registered;
  const entries = listing?.entries.filter(entry => hidden || !entry.hidden) ?? [];
  const hiddenCount = listing?.hidden_count ?? 0;
  const onlyHidden = !hidden && hiddenCount > 0;
  const changed = failure instanceof WorkspaceHostError && failure.kind === 'changed';
  const pagingDisabled = locked || !!pending || path !== listing?.path || filter !== page?.query;
  const up = listing?.breadcrumbs.at(-2);

  return <Modal open title={tx(chooseParent ? 'workspace:managed.choose' : 'workspace:workspace-navigation.add-workspace')}
    closeLabel={tx('workspace:workspace-navigation.close-dialog')} onClose={dismiss}
    className="w-[min(640px,100%)]" description={tx(chooseParent ? 'workspace:managed.parentNote' : 'workspace:folder-browser.description')}
    footer={<>
      <Button variant="outline" onClick={dismiss}>{tx('common:conversation-composer.cancel')}</Button>
      <Button variant="default" disabled={listing?.path !== path || !!pending || !!uncertain || !!created} onClick={add}>{tx(chooseParent ? 'workspace:managed.select' : 'workspace:folder-browser.add-folder')}</Button>
    </>}>
    <div className="grid gap-3">
      <form className="flex gap-2" onSubmit={event => { event.preventDefault(); navigate(path); }}>
        <Input className="min-w-0 flex-1" data-modal-autofocus aria-label={tx('workspace:folder-browser.path')} value={path}
          placeholder={tx('workspace:folder-browser.path')} disabled={locked} onChange={event => setPath(event.target.value)} />
        <Button type="submit" variant="outline" disabled={locked || !path}>{tx('workspace:folder-browser.go')}</Button>
      </form>
      {listing && <div className="flex items-center gap-2">
        <Button size="sm" variant="outline" disabled={locked || !up} onClick={() => up && navigate(up)}>{tx('workspace:folder-browser.up')}</Button>
        <nav className="min-w-0" aria-label={tx('workspace:folder-browser.location')}>
          <ol className="flex flex-wrap items-center gap-1 list-none m-0 p-0 text-sm wrap-anywhere">
            {listing.breadcrumbs.map((crumb, index) => <li key={crumb}>
              {index > 1 && <span aria-hidden="true"> / </span>}
              {index === listing.breadcrumbs.length - 1
                ? <span aria-current="location" title={listing.path}>{crumb.split('/').filter(Boolean).at(-1) ?? crumb}</span>
                : <button type="button" className="underline" disabled={locked} onClick={() => navigate(crumb)}>{crumb.split('/').filter(Boolean).at(-1) ?? crumb}</button>}
            </li>)}
          </ol>
        </nav>
      </div>}
      {listing && <>
        <div className="flex flex-wrap items-center justify-between gap-2">
          <form className="flex gap-2" onSubmit={event => { event.preventDefault(); navigate(listing.path, filter); }}>
            <Input type="search" aria-label={tx('workspace:folder-browser.filter')} placeholder={tx('workspace:folder-browser.filter')}
              disabled={locked} value={filter} onChange={event => setFilter(event.target.value)} />
            <Button type="submit" size="sm" variant="outline" disabled={locked}>{tx('workspace:folder-browser.apply-filter')}</Button>
          </form>
          <label className="flex items-center gap-2 text-sm">
            <input type="checkbox" checked={hidden} onChange={event => setHidden(event.target.checked)} />
            {tx('workspace:folder-browser.show-hidden', { p0: hiddenCount })}
          </label>
        </div>
        <ul key={page?.cursor} className="max-h-[280px] min-h-14 overflow-auto list-none m-0 p-0 border rounded-[10px] [border-color:var(--input)]" aria-label={listing.path} aria-busy={pending === 'list' || undefined}>
          {entries.map(entry => <li key={entry.name}><Button className="w-full justify-start whitespace-normal text-left wrap-anywhere" variant="ghost" disabled={locked} onClick={() => navigate(childPath(listing.path, entry.name))}>
            <IconFolderClose16 aria-hidden="true" />{entry.name}
            {entry.symlink && <span className="text-xs text-muted-foreground">{tx('workspace:folder-browser.symlink')}</span>}
          </Button></li>)}
          {entries.length === 0 && <li className="p-3 text-sm">{tx(onlyHidden ? 'workspace:folder-browser.only-hidden' : 'workspace:folder-browser.empty')}</li>}
        </ul>
        {(listing.next_cursor || page?.cursor || changed) && <div className="flex items-center gap-2">
          {(page?.cursor || changed) && <Button size="sm" variant="outline" disabled={pagingDisabled} onClick={() => navigate(listing.path, filter)}>{tx('workspace:folder-browser.first')}</Button>}
          {!changed && (listing.next_cursor
            ? <Button size="sm" variant="outline" disabled={pagingDisabled} onClick={() => navigate(listing.path, filter, listing.next_cursor)}>{tx('workspace:folder-browser.next')}</Button>
            : <span role="status" className="text-sm">{tx('workspace:folder-browser.last')}</span>)}
        </div>}
        {name === undefined ? <Button className="justify-self-start" variant="outline" size="sm" disabled={locked || !!pending} onClick={() => setName('')}>{tx('workspace:folder-browser.new-folder')}</Button>
          : <form className="flex flex-wrap items-center gap-2" onSubmit={event => { event.preventDefault(); mkdir(); }}>
            <Input aria-label={tx('workspace:folder-browser.folder-name')} placeholder={tx('workspace:folder-browser.folder-name')}
              disabled={busy || !!uncertain} value={name} onChange={event => setName(event.target.value)} />
            <Button variant="ghost" type="submit" size="sm" disabled={!!pending || !name}>{tx(uncertain ? 'workspace:folder-browser.check-folder' : 'workspace:folder-browser.create-folder')}</Button>
            {!uncertain && <Button size="sm" variant="ghost" disabled={busy} onClick={() => setName(undefined)}>{tx('common:conversation-composer.cancel')}</Button>}
          </form>}
      </>}
      {pending === 'list' && <p role="status">{tx('workspace:folder-browser.loading')}</p>}
      {uncertain && <p role="status">{tx('workspace:folder-browser.uncertain')}</p>}
      {failure != null && <p role="alert">{created && `${tx('workspace:folder-browser.created-navigation-failed', { p0: created })} `}{failure instanceof WorkspaceRegisteredElsewhere
        ? tx('workspace:folder-browser.registered-elsewhere', { p0: failure.registeredPath })
        : tx(workspaceFolderErrorKey(failure instanceof WorkspaceHostError ? failure.kind : undefined))}</p>}
      {!listing && failure != null && <Button variant="outline" onClick={loadHome}>{tx('workspace:folder-browser.retry')}</Button>}
    </div>
  </Modal>;
}
