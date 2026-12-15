import { presentationWarning } from '../../document/diagnostics';
import { memo, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { useSelector } from '@xstate/react';
import clsx from 'clsx';
import { AlertTriangleIcon, ChevronDownIcon, FolderIcon, PlusIcon, RefreshCwIcon, SearchIcon } from 'lucide-react';
import type { WorkflowFileSummary } from '../../../../../../protocol/app-server/v92';
import { useTranslation } from '../../../../locale/react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { InputGroup, InputGroupAddon, InputGroupInput } from '@/components/ui/input-group';
import { Spinner } from '@/components/ui/spinner';
import { Switch } from '@/components/ui/switch';
import { CatalogHeader } from '../../../../presentation/catalog/CatalogHeader';
import { CardMenu } from '../../../../presentation/catalog/CardMenu';
import { TransferDialog, transferActions, type TransferIntent } from '../../../resources/shared/ResourceTransfer';
import { CatalogSearch, CatalogViewSwitch, type CatalogView } from '../../../../presentation/catalog/CatalogControls';
import { catalogCss } from '../../../../presentation/catalog/catalogCss';
import { CatalogListSkeleton } from '../../../../presentation/primitives/Skeleton';
import { IconCopyOutline16, IconEditOutline16, IconTrashOutline16 } from '../../../../presentation/primitives/icons';
import type { WorkspaceAuthority } from '../../../../workspaces/authority';
import type { LibraryOperation, WorkflowLibraryActor, WorkflowLibrarySnapshot } from '../../machines/library';
import type { WorkflowSurfaceActor } from '../../machines/surface';
import { USER_SCOPE, type WorkflowFailure, type WorkflowScope } from '../../port';
import { IconFile } from '../icons';
import { WorkflowIcon } from '../WorkflowIcon';
import { FailureText } from '../notices';
import { LibraryDialog } from './dialogs';

const VIEW = 'rustx-workflows-library-view';
const readView = (): CatalogView => {
  try { return localStorage.getItem(VIEW) === 'list' ? 'list' : 'cards'; } catch { return 'cards'; }
};

function useModified() {
  const tx = useTranslation();
  return useMemo(() => {
    const format = new Intl.DateTimeFormat(tx.language, { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' });
    return (ms: number | null | undefined) => ms == null ? '' : format.format(ms);
  }, [tx.language]);
}

/** The selected Workspace library and its independently authored Global section. */
export function WorkflowLibrary({ surface, authority }: { surface: WorkflowSurfaceActor; authority: WorkspaceAuthority }) {
  const tx = useTranslation();
  const library = useSelector(surface, snapshot => snapshot.context.library);
  const globalLibrary = useSelector(surface, snapshot => snapshot.context.globalLibrary);
  const globalState = useSelector(globalLibrary, snapshot => snapshot);
  const state = useSelector(library, snapshot => snapshot);
  const { scope, observation } = state.context;
  const listing = observation?.listing;
  // While a read replaces the shown listing, nothing new starts from it.
  const settled = state.matches('ready');
  // Every time Level 1 is shown it lists the selected scope afresh.
  useEffect(() => library.send({ type: 'ACTIVATE' }), [library]);
  const catalog = useSyncExternalStore(authority.subscribe, authority.getCatalog);
  useEffect(() => { if (!catalog) void authority.observe().catch(() => {}); }, [catalog, authority]);
  const workspaces = catalog?.workspaces ?? [];
  const [tab, setTab] = useState<'workspace' | 'global'>(scope.kind === 'workspace' ? 'workspace' : 'global');
  const select = (next: WorkflowScope) => { library.send({ type: 'SCOPE', scope: next }); };
  const chooseTab = (next: 'workspace' | 'global') => {
    setTab(next);
    if (next === 'global') select(USER_SCOPE);
    else {
      const id = workspaces.find(row => row.id === state.context.lastWorkspaceId)?.id;
      if (id) select({ kind: 'workspace', workspaceId: id });
    }
  };
  const [query, setQuery] = useState('');
  const [view, setView] = useState(readView);
  const chooseView = (next: CatalogView) => { setView(next); try { localStorage.setItem(VIEW, next); } catch { /* view preference only */ } };
  const workspace = scope.kind === 'workspace' ? workspaces.find(row => row.id === scope.workspaceId) : undefined;
  const scopeLabel = scope.kind === 'user' ? tx('workflows:scope.global-files') : workspace?.displayName ?? '';
  const showingWorkspace = tab === 'workspace';
  const revoked = showingWorkspace && scope.kind === 'workspace' && !!catalog && !workspace;
  useEffect(() => { if (showingWorkspace) globalLibrary.send({ type: 'ACTIVATE' }); }, [showingWorkspace, globalLibrary]);
  const [transferIntent, setTransferIntent] = useState<TransferIntent>();
  const transfer = observation?.port.transferResource;
  const workspaceDirectory = listing?.target.kind === 'workspace' ? listing.target.directory : undefined;
  const globalListing = globalState.context.observation?.listing;
  const transferAvailable = showingWorkspace && workspace && transfer && workspaceDirectory;
  const transferDisabled = !settled || !globalState.matches('ready') || !!listing?.diagnostic || !!globalListing?.diagnostic;
  const globalLabel = tx('resources:scope.global');
  const startTransfer = useCallback((from: WorkflowScope['kind'], file: WorkflowFileSummary, operation: TransferIntent['operation']) => {
    if (!transferAvailable || !file.id || transferDisabled) return;
    const listing = library.getSnapshot().context.observation?.listing;
    const globalListing = globalLibrary.getSnapshot().context.observation?.listing;
    const [source, destination] = from === 'user' ? [globalListing, listing] : [listing, globalListing];
    const ids = (rows: typeof listing) => rows?.files.flatMap(row => row.id ? [row.id] : []) ?? [];
    setTransferIntent({
      operation, family: 'workflow', from, name: file.id, revision: file.revision,
      directory: workspaceDirectory, destinationLabel: from === 'user' ? workspace.displayName : globalLabel,
      taken: new Set([...ids(source).filter(id => id !== file.id), ...ids(destination)]),
      transfer,
    });
  }, [transferAvailable, transferDisabled, workspaceDirectory, workspace, globalLabel, transfer, library, globalLibrary]);
  const onTransfer = transferAvailable ? startTransfer : undefined;
  const context = listing && !(showingWorkspace && !workspace) && <p className={catalogCss.context}>{scopeLabel}<span aria-hidden> · </span>{listing.files.length === 1 ? tx('workflows:library.count-one') : tx('workflows:library.count', { p0: listing.files.length })}</p>;

  return <section className={catalogCss.library} aria-labelledby="workflows-title">
    <CatalogHeader id="workflows-title" title={tx('workflows:library.title')}>
      <Button variant="default" size="sm" disabled={!settled || !listing || (showingWorkspace && (!workspace || revoked))}
        onClick={() => library.send({ type: 'CONFIRM', kind: 'create' })}>
        <PlusIcon className="size-3.5" aria-hidden="true" />
        <span>{tx('workflows:library.new')}</span>
      </Button>
    </CatalogHeader>
    <div className={clsx(catalogCss.controls, !showingWorkspace && catalogCss.globalControls)}>
      <div className={catalogCss.controlsLeft}>
        <div className={catalogCss.tabs} role="tablist" aria-label={tx('workflows:library.scopes')}>
          {(['workspace', 'global'] as const).map(name => <button key={name} type="button" role="tab" aria-selected={tab === name} className={clsx(catalogCss.tab, tab === name && catalogCss.tabActive)} onClick={() => chooseTab(name)}>
            {tx(name === 'workspace' ? 'workflows:scope.workspace' : 'workflows:scope.global')}
          </button>)}
        </div>
        {showingWorkspace && <WorkspaceChooser workspaces={workspaces} selected={workspace?.id} onSelect={id => select({ kind: 'workspace', workspaceId: id })} />}
      </div>
      <div className={catalogCss.controlsRight}>
        <CatalogSearch label={tx('workflows:library.search')} value={query} onChange={setQuery} />
        <CatalogViewSwitch view={view} onChange={chooseView} />
        <Button variant="outline" size="icon-sm" aria-label={tx('resources:refresh')} title={tx('resources:refresh')}
          disabled={!settled && !state.matches('failed')} onClick={() => {
            library.send({ type: 'REFRESH' });
            if (showingWorkspace) globalLibrary.send({ type: 'REFRESH' });
          }}>
          <RefreshCwIcon className="size-3.5" aria-hidden="true" />
        </Button>
      </div>
    </div>
    {context}
    {showingWorkspace && catalog && !workspaces.length ? <p className={catalogCss.state}>{tx('workflows:library.no-workspaces')}</p>
      : showingWorkspace && scope.kind === 'user' ? <p className={catalogCss.state} role="status">{tx('workflows:scope.choose-workspace')}</p>
      : <WorkflowFiles library={library} state={state} scopeLabel={scopeLabel} query={query} view={view} revoked={revoked}
        onTransfer={onTransfer} transferDisabled={transferDisabled} />}
    {showingWorkspace && workspace && <section className={catalogCss.scopeGroup} aria-label={tx('resources:scope.inherited')}>
      <h2 className={catalogCss.context}>{tx('resources:scope.inherited')}{globalListing && <> · {globalListing.files.length}</>}</h2>
      <WorkflowFiles library={globalLibrary} state={globalState} scopeLabel={tx('workflows:scope.global-files')} query={query} view={view}
        onTransfer={onTransfer} transferDisabled={transferDisabled} />
    </section>}
    {transferIntent && <TransferDialog intent={transferIntent} close={() => setTransferIntent(undefined)} refresh={() => {
      library.send({ type: 'REFRESH' });
      globalLibrary.send({ type: 'REFRESH' });
    }} />}
  </section>;
}

type StartTransfer = (scope: WorkflowScope['kind'], file: WorkflowFileSummary, operation: TransferIntent['operation']) => void;

function WorkflowFiles({ library, state, scopeLabel, query, view, revoked, onTransfer, transferDisabled }: {
  library: WorkflowLibraryActor; state: WorkflowLibrarySnapshot; scopeLabel: string; query: string; view: CatalogView; revoked?: boolean;
  onTransfer?: StartTransfer;
  transferDisabled: boolean;
}) {
  const tx = useTranslation();
  const { scope, observation, listFailure, operationFailure, confirmation, switches } = state.context;
  const listing = observation?.listing;
  const settled = state.matches('ready');
  const modified = useModified();
  const operationName = (operation: LibraryOperation) => tx(`workflows:library.${operation.kind === 'create' ? 'new' : operation.kind}`);
  const needle = query.trim().toLowerCase();
  const rows = listing?.files ?? [];
  const files = needle ? rows.filter(file => [file.file_name, file.description ?? '', file.relative_path, file.display?.title ?? '', file.display?.description ?? ''].some(text => text.toLowerCase().includes(needle))) : rows;
  let body;
  if (revoked || listFailure?.kind === 'unavailable') body = <div className={catalogCss.state} role="alert"><p className="m-0">{tx('workflows:library.unavailable')}</p><Button variant="outline" size="sm" onClick={() => library.send({ type: 'REFRESH' })}>{tx('workflows:library.retry')}</Button></div>;
  else if (state.matches('failed') && listFailure) body = <div className={catalogCss.state} role="alert"><p className="m-0">{tx('workflows:library.read-failed', { p0: listFailure.kind === 'failed' ? listFailure.message : listFailure.kind })}</p><Button variant="outline" size="sm" onClick={() => library.send({ type: 'REFRESH' })}>{tx('workflows:library.retry')}</Button></div>;
  else if (!listing) body = <CatalogListSkeleton label={tx('workflows:library.loading')} />;
  else if (listing.diagnostic) body = <p className={catalogCss.state} role="alert">{tx('workflows:library.directory-invalid', { p0: listing.diagnostic.reason })}</p>;
  else if (!files.length) body = <p className={catalogCss.state}>{query.trim() ? tx('workflows:library.empty-search') : tx('workflows:library.empty')}</p>;
  else body = <ul className={view === 'cards' ? catalogCss.cards : catalogCss.list} aria-label={tx('workflows:library.title')}>
    {files.map(file => <WorkflowRow key={file.file_name} file={file} library={library} scope={scope}
      view={view} settled={settled} modified={modified} onTransfer={onTransfer} transferDisabled={transferDisabled}
      unconfigurable={!listing.configuration_revision} blocked={!!switches?.readFailure}
      desired={file.id ? switches?.desired.get(file.id)?.enabled : undefined}
      failure={file.id ? switches?.failures.get(file.id) : undefined} />)}
  </ul>;

  return <>
    {switches?.readFailure && <div className={catalogCss.banner} role="alert">
      <FailureText failure={switches.readFailure} />
      <Button variant="outline" size="sm" onClick={() => library.send({ type: 'REFRESH' })}>{tx('workflows:library.retry')}</Button>
    </div>}
    {operationFailure && <div className={catalogCss.banner} role="alert">
      <span>
        {operationFailure.failure.kind === 'uncertain'
          ? tx('workflows:library.operation-uncertain', { p0: operationName(operationFailure.operation) })
          : <FailureText failure={operationFailure.failure} operation={operationName(operationFailure.operation)} />}
      </span>
      {!confirmation && <Button variant="outline" size="sm" onClick={() => library.send({ type: 'DISMISS' })}>{tx('workflows:notice.dismiss')}</Button>}
    </div>}
    {body}
    {confirmation && <LibraryDialog key={confirmation.seq} confirmation={confirmation} scopeLabel={scopeLabel} library={library} />}
  </>;
}

const WorkflowRow = memo(function WorkflowRow({ file, library, scope, view, settled, modified, onTransfer, transferDisabled, unconfigurable, blocked, desired, failure }: {
  file: WorkflowFileSummary; library: WorkflowLibraryActor; scope: WorkflowScope; view: CatalogView;
  settled: boolean; modified: ReturnType<typeof useModified>; onTransfer?: StartTransfer; transferDisabled: boolean;
  unconfigurable: boolean; blocked: boolean; desired?: boolean; failure?: WorkflowFailure;
}) {
  const tx = useTranslation();
  const name = file.display?.title ?? file.id ?? file.file_name, off = failing(file);
  // The library machine binds a confirmation or an opened editor to the
  // accepted observation it starts from; the UI only names the file.
  const open = () => library.send({ type: 'OPEN', file: file.file_name });
  const confirm = (kind: 'edit' | 'copy' | 'delete') => library.send({ type: 'CONFIRM', kind, file: file.file_name });
  // As a Dify draft, an unfinished workflow is still edited and copied;
  // only a file that cannot be read is not.
  const actions = [
    { id: 'edit', label: tx('workflows:library.edit'), icon: <IconEditOutline16 />, disabled: !settled || !file.id || !file.revision || unreadable(file) },
    { id: 'copy', label: tx('workflows:library.copy'), icon: <IconCopyOutline16 />, disabled: !settled || !file.id || !file.revision || unreadable(file) },
    ...(onTransfer ? transferActions(tx, scope.kind, transferDisabled || !file.id || !file.revision || unreadable(file)) : []),
    { type: 'separator' as const, id: 'separator' },
    { id: 'delete', label: tx('workflows:library.delete'), icon: <IconTrashOutline16 />, danger: true, disabled: !settled || !file.id || !file.revision },
  ];
  const act = (action: string) => {
    if (action === 'edit') confirm('edit');
    else if (action === 'copy') confirm('copy');
    else if (action === 'delete') confirm('delete');
    else onTransfer?.(scope.kind, file, action === 'copy-scope' ? 'copy' : 'move');
  };

  return <li className={clsx(view === 'cards' ? catalogCss.card : catalogCss.listCard, unreadable(file) && catalogCss.invalidCard)}>
    <div className={catalogCss.cardHead}>
      <button type="button" className={catalogCss.cardOpen} onClick={open} disabled={!settled || !file.id || !file.revision} aria-label={file.display?.title ?? file.id ?? file.file_name}>
        <span className={catalogCss.fileTile}>{unreadable(file) ? <IconFile size={20} /> : <WorkflowIcon icon={file.display?.icon} size={20} />}</span>
        <span className={catalogCss.cardName}>
          <span className={catalogCss.cardTitle}>{file.display?.title ?? file.id ?? file.file_name}</span>
          {file.display && <span className={catalogCss.cardId}>{file.id}</span>}
        </span>
      </button>
      <div className="flex items-center gap-1.5 shrink-0 relative z-1">
        {desired !== undefined && !blocked && <Spinner className="size-3.5" aria-label={tx('workflows:dialog.saving')} />}
        <Switch aria-label={tx('workflows:library.enable', { p0: name })} checked={(desired ?? file.enabled) && !off}
          disabled={!settled || !file.id || off || unconfigurable || blocked} className={catalogCss.enable}
          title={tx(off ? 'workflows:library.enable-failing' : unconfigurable ? 'workflows:library.enable-unconfigurable' : scope.kind === 'user' ? 'workflows:library.enable-global' : 'workflows:library.enable-workspace')}
          onCheckedChange={enabled => library.send({ type: 'ENABLE', file: file.file_name, enabled })} />
        <CardMenu label={tx('workflows:library.actions', { p0: file.file_name })} items={actions} onSelect={act} />
      </div>
    </div>
    <div className={catalogCss.cardBody}>
      <FileFacts file={file} />
      {failure && <p className={catalogCss.invalid} role="alert">
        <FailureText failure={failure} operation={tx(file.enabled ? 'workflows:library.operation-disable' : 'workflows:library.operation-enable')} />
      </p>}
      <div className={catalogCss.cardFoot}>
        <span className={catalogCss.path}><IconFile size={13} /><span className={catalogCss.pathText}>{file.relative_path}</span></span>
        <span className={catalogCss.time}>{modified(file.modified_ms)}</span>
      </div>
    </div>
  </li>;
});

/** A file the editor cannot open: unparseable, or not a Workflow at all.
 * A parsed file the check rejects is an unfinished workflow instead. */
const unreadable = (file: WorkflowFileSummary) => !!file.diagnostic && file.nodes == null;
/** A file the check rejects, unreadable or unfinished: never enabled. */
const failing = (file: WorkflowFileSummary) => !!file.diagnostic && !presentationWarning(file.diagnostic);

function FileFacts({ file }: { file: WorkflowFileSummary }) {
  const tx = useTranslation();
  const diagnostic = file.diagnostic;
  if (diagnostic && unreadable(file)) return <p className={clsx(catalogCss.cardDescription, catalogCss.invalid)}>
    <AlertTriangleIcon className="size-3.5 shrink-0" aria-hidden="true" />
    <span><strong>{tx('workflows:library.unreadable')}</strong> · {diagnostic.reason}{diagnostic.path !== '$' && <> <code className="font-mono text-[11px]">{diagnostic.path}</code></>}</span>
  </p>;
  const warning = presentationWarning(diagnostic);
  return <p className={catalogCss.cardDescription}>
    <span>{file.display?.description ?? file.description}</span>
    {diagnostic && <Badge variant="warning" size="sm" title={`${diagnostic.reason}${diagnostic.path !== '$' ? ` · ${diagnostic.path}` : ''}`}>
      <AlertTriangleIcon className="size-3" aria-hidden="true" />
      {tx(warning ? 'workflows:library.presentation-warning' : 'workflows:library.unchecked')}
    </Badge>}
    {file.shadows_global && <Badge variant="outline" size="sm" title={tx('workflows:library.shadows-global-detail')}>{tx('workflows:library.shadows-global')}</Badge>}
  </p>;
}

/** A searchable chooser over the Product Host's registered Workspaces. */
function WorkspaceChooser({ workspaces, selected, onSelect }: { workspaces: readonly { id: string; displayName: string; displayPath: string }[]; selected?: string; onSelect: (id: string) => void }) {
  const tx = useTranslation();
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [active, setActive] = useState(0);
  const trigger = useRef<HTMLButtonElement>(null);
  const matches = workspaces.filter(row => `${row.displayName} ${row.displayPath}`.toLowerCase().includes(query.trim().toLowerCase()));
  const current = workspaces.find(row => row.id === selected);
  const close = (focus = true) => { setOpen(false); setQuery(''); setActive(0); if (focus) trigger.current?.focus(); };
  const choose = (id: string) => { onSelect(id); close(); };
  return <div className={catalogCss.chooserWrap}>
    <button ref={trigger} type="button" className={catalogCss.chooser} aria-haspopup="listbox" aria-expanded={open} onClick={() => setOpen(value => !value)}
      aria-label={tx('workflows:scope.chooser-label', { p0: current?.displayName ?? '' })}>
      <span className={catalogCss.chooserValue}><FolderIcon className="size-3.5 text-muted-foreground shrink-0" aria-hidden="true" /><span className="truncate">{current?.displayName ?? tx('workflows:scope.choose-workspace')}</span></span>
      <ChevronDownIcon className="size-3.5 text-muted-foreground shrink-0" aria-hidden="true" />
    </button>
    {open && <div className={catalogCss.popover} onKeyDown={event => {
      if (event.key === 'Escape') { event.stopPropagation(); close(); }
      else if (event.key === 'ArrowDown') { event.preventDefault(); setActive(index => Math.min(index + 1, matches.length - 1)); }
      else if (event.key === 'ArrowUp') { event.preventDefault(); setActive(index => Math.max(index - 1, 0)); }
      else if (event.key === 'Enter' && matches[active]) { event.preventDefault(); choose(matches[active].id); }
    }} onBlur={event => { if (!event.currentTarget.contains(event.relatedTarget)) close(false); }}>
      <InputGroup>
        <InputGroupAddon align="inline-start">
          <SearchIcon className="size-3.5 text-muted-foreground" aria-hidden="true" />
        </InputGroupAddon>
        <InputGroupInput size="sm" autoFocus value={query} onChange={event => { setQuery(event.target.value); setActive(0); }} placeholder={tx('workflows:scope.search-workspaces')} aria-label={tx('workflows:scope.search-workspaces')} aria-controls="workflow-workspaces" aria-activedescendant={matches[active] ? `workflow-workspace-${matches[active].id}` : undefined} />
      </InputGroup>
      <ul id="workflow-workspaces" role="listbox" className={catalogCss.options} aria-label={tx('workflows:scope.choose-workspace')}>
        {matches.map((row, index) => <li key={row.id} id={`workflow-workspace-${row.id}`} role="option" aria-selected={row.id === selected} className={clsx(catalogCss.option, index === active && catalogCss.optionActive)}
          onMouseDown={event => event.preventDefault()} onClick={() => choose(row.id)}>
          <FolderIcon className="size-3.5 text-muted-foreground shrink-0" aria-hidden="true" />
          <span className="truncate">{row.displayName}</span>
          <small className={catalogCss.optionSub}>{row.displayPath}</small>
        </li>)}
        {!matches.length && <li className={clsx(catalogCss.muted, 'px-2 py-2')}>{tx('workflows:scope.no-workspace-match')}</li>}
      </ul>
    </div>}
  </div>;
}
