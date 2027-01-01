import { randomUuid } from '../../../protocol/app-server/random';
import { createContext, useRef, useState } from 'react';
import { CatalogHeader } from '../presentation/catalog/CatalogHeader';
import { Button } from '@/components/ui/button';
import { ChevronDownIcon } from 'lucide-react';
import { Collapsible, CollapsiblePanel, CollapsibleTrigger } from '@/components/ui/collapsible';
import { Checkbox } from '@/components/ui/checkbox';
import { Tabs, TabsList, TabsTab } from '@/components/ui/tabs';
import { Select, SelectTrigger, SelectValue, SelectPopup, SelectItem } from '@/components/ui/select';
import { Input } from '../presentation/primitives/Input';
import { Modal } from '../presentation/primitives/Modal';
import { useTranslation } from '../locale/react';
import type {
  ProductHostWorkspace as Row,
  ManagedWorkspaceRequest,
  TemplatePreview,
  WorkspaceParent,
  ProductHostWorkspaces,
} from '../../shared/workspaces/host';
import { WorkspaceHostError } from '../../shared/workspaces/host';
import type { WorkspaceAssociations } from './associations';
import { WorkspaceFolderDialog } from './WorkspaceFolderDialog';
import { actionError } from '../bindings/action-error';

export interface WorkspaceRequest {
  page: 'manage' | 'details' | 'add';
  id?: string;
  select: (id: string) => void;
}
export const WorkspaceActions = createContext<((request: WorkspaceRequest) => void) | undefined>(undefined);
type Page = WorkspaceRequest['page'] | 'parent' | 'existing' | 'delete' | 'unregister' | 'lookup';
function Choice({
  label,
  value,
  items,
  change,
}: {
  label: string;
  value: string;
  items: Map<string, string>;
  change: (id: string) => void;
}) {
  return (
    <Select
      value={value}
      items={Object.fromEntries(items)}
      onValueChange={(id) => {
        if (id !== null) change(id);
      }}
    >
      <SelectTrigger aria-label={label}>
        <SelectValue />
      </SelectTrigger>
      <SelectPopup>
        {Array.from(items, ([id, title]) => (
          <SelectItem key={id} value={id}>
            {title}
          </SelectItem>
        ))}
      </SelectPopup>
    </Select>
  );
}

function readCreations(prefix: string) {
  const requests = new Map<string, ManagedWorkspaceRequest>();
  try {
    for (const key of Object.keys(sessionStorage)) {
      if (!key.startsWith(prefix)) continue;
      try {
        const saved = JSON.parse(sessionStorage.getItem(key) ?? 'null');
        if (
          typeof saved?.operationId === 'string' && key === prefix + saved.operationId &&
          typeof saved.displayName === 'string' &&
          ((saved.sourceId === undefined && saved.revision === undefined) ||
            (typeof saved.sourceId === 'string' && typeof saved.revision === 'string'))
        ) requests.set(saved.operationId, saved);
      } catch {
        // A malformed entry must not hide other requests.
      }
    }
  } catch {
    // Private browsing can block session storage.
  }
  return requests;
}

function focusRestoredName(node: HTMLInputElement | null) {
  if (node?.value) node.focus();
}

function focusTitle(node: HTMLHeadingElement | null) {
  node?.focus({ preventScroll: true });
}

export function WorkspaceManager({
  request,
  current,
  showPanel,
  panel,
  host,
  associations,
  rows,
  active,
  close,
  removed,
  setup,
}: {
  request: WorkspaceRequest;
  current: () => boolean;
  showPanel: () => void;
  panel: boolean;
  host: ProductHostWorkspaces;
  associations: WorkspaceAssociations;
  rows: Row[];
  active?: string;
  close: () => void;
  removed: (id: string) => void;
  setup: (id: string, preview: TemplatePreview) => void;
}) {
  const tx = useTranslation();
  const [mutation] = useState(() => associations.captureMutation()!);
  const { scope } = mutation;
  const [page, setPage] = useState<Page>(request.page);
  const [templates, setTemplates] = useState(false);
  const eligible = rows.filter((row) => row.templateEligible && !row.removing);
  const [blank, setBlank] = useState(() => !eligible.length && !request.id);
  const [target, setTarget] = useState(request.id ?? eligible[0]?.id);
  const row = rows.find((w) => w.id === target);
  const [name, setName] = useState('');
  const [parent, setParent] = useState<WorkspaceParent>();
  const [inspection, setInspection] = useState<TemplatePreview>();
  const generation = useRef(0);
  const [reviewed, setReviewed] = useState(false);
  const [origin, setOrigin] = useState('all');
  const [query, setQuery] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const prefix = JSON.stringify(['workspace-creation', scope.endpoint]) + ':';
  const [requests, setRequests] = useState(() => readCreations(prefix));
  const [operation, setOperation] = useState(requests.keys().next().value ?? '');
  const pending = requests.get(operation.trim());
  const [resume, setResume] = useState(false);
  const selectOperation = (id: string) => {
    setResume(false);
    setOperation(id);
  };
  const remember = (id: string, input?: ManagedWorkspaceRequest) => {
    const next = new Map(requests);
    if (input) next.set(id, input);
    else next.delete(id);
    setRequests(next);
    try {
      if (input) sessionStorage.setItem(prefix + id, JSON.stringify(input));
      else sessionStorage.removeItem(prefix + id);
    } catch {
      // Storage may be disabled. Keep the request available in this dialog.
    }
  };
  const go = (next: Page, id = target) => {
    if (next === 'manage' && !panel) {
      showPanel();
    }
    setResume(false);
    generation.current++;
    setPage(next);
    setTarget(id);
    setError('');
    setInspection(undefined);
    setReviewed(false);
  };
  const run = async (action: () => Promise<void>) => {
    if (busy || !current()) return;
    setBusy(true);
    setError('');
    try {
      await action();
    } catch (cause) {
      setError(actionError(cause));
    } finally {
      setBusy(false);
    }
  };
  const added = async (id: string, signal: AbortSignal) => {
    if (!(await associations.commitRegistration(mutation, id, signal))) return false;
    if (!current()) return false;
    request.select(id);
    return true;
  };
  const finish = async (id: string, operationId: string) => {
    if (await added(id, new AbortController().signal)) {
      if (inspection && !blank && page === 'add') setup(id, inspection);
      remember(operationId);
      close();
    } else {
      setPage('lookup');
      setError(tx('workspace:managed.unknown'));
    }
  };
  const submit = (input: ManagedWorkspaceRequest) =>
    run(async () => {
      selectOperation(input.operationId);
      remember(input.operationId, input);
      let created = false;
      try {
        const id = await host.createManagedWorkspace!(scope, input);
        created = true;
        await finish(id, input.operationId);
      } catch (cause) {
        if (
          !created && cause instanceof WorkspaceHostError && !cause.uncertain &&
          ['invalid', 'changed', 'already-exists', 'not-found'].includes(cause.kind ?? '')
        ) {
          remember(input.operationId);
          go('add', input.sourceId);
          setParent(input.parent);
          setBlank(!input.sourceId);
          setName(input.displayName);
          setError(tx('workspace:managed.stale'));
          return;
        }
        setPage('lookup');
        setError(tx('workspace:managed.unknown') + ' ' + actionError(cause));
      }
    });
  const create = () =>
    submit({
      operationId: randomUuid(),
      displayName: name.trim(),
      ...(parent && { parent }),
      ...(!blank && row && inspection ? { sourceId: row.id, revision: inspection.revision } : {}),
    });
  const lookup = () =>
    run(async () => {
      setResume(false);
      const id = operation.trim();
      const result = await host.lookupManagedWorkspace!(scope, id);
      if (result.status === 'created') await finish(result.id, id);
      else {
        if (result.status === 'removed') remember(id);
        setResume(result.status === 'pending' && !!pending);
        setError(tx(`workspace:managed.${result.status}`));
      }
    });
  const update = (item: Row) =>
    run(async () => {
      await host.setTemplateEligibility!(
        scope,
        item.id,
        !item.templateEligible,
        item.templateEligible ? undefined : inspection?.revision,
      );
      if (mutation.commit() && current()) go('manage');
    });
  const remove = (item: Row) =>
    run(async () => {
      if (page === 'delete') await host.deleteManagedWorkspace!(scope, item.id);
      else await host.removeWorkspace(scope, item.id);
      if (mutation.commit(item.id) && current()) {
        removed(item.id);
        go('manage');
      }
    });
  const origins = new Map([
    ['all', tx('workspace:managed.all')],
    ['existing', tx('workspace:managed.existing')],
    ['blank', tx('workspace:managed.blank')],
  ]);
  for (const w of rows) if (w.managed?.sourceId) origins.set(w.managed.sourceId, w.managed.sourceName ?? w.managed.sourceId);
  const source = (w: Row) => (w.managed ? (w.managed.sourceId ?? 'blank') : 'existing');
  const filtered = (templates ? eligible : rows).filter(
    (w) =>
      (origin === 'all' || origin === source(w)) &&
      [w.displayName, w.displayPath].some((v) => v.toLowerCase().includes(query.toLowerCase())),
  );
  const identity = (item: Row) => (
    <div className="min-w-0">
      <strong>{item.displayName}</strong>
      <p className="text-muted-foreground">
        {origins.get(source(item))} ·{' '}
        {tx(item.templateEligible ? 'workspace:managed.eligible' : 'workspace:managed.private')}
      </p>
      <code className="text-[13px]">{item.displayPath}</code>
    </div>
  );
  const inspect = (item: Row) =>
    run(async () => {
      setReviewed(false);
      setInspection(undefined);
      const expected = generation.current;
      const result = await host.inspectTemplate!(scope, item.id);
      if (expected === generation.current && current()) setInspection(result);
    });
  const preview = (item: Row) => inspection && (
    <div className="grid min-w-0 gap-3 wrap-anywhere">
      <div className="grid gap-2">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <span className="font-medium">{tx('workspace:managed.copy')} <span className="text-muted-foreground">({inspection.files.length})</span></span>
          <Collapsible className="contents">
            <CollapsibleTrigger render={<Button variant="ghost" size="sm" className="group" />}>
              {tx('workspace:managed.excluded')}
              <ChevronDownIcon className="size-3.5 group-data-panel-open:rotate-180" />
            </CollapsibleTrigger>
            <CollapsiblePanel className="basis-full text-sm text-muted-foreground">
              {tx('workspace:managed.exclusions')}
            </CollapsiblePanel>
          </Collapsible>
        </div>
        {inspection.files.length ? (
          <ul className="m-0 max-h-40 list-none overflow-auto rounded-lg bg-muted px-3 py-2 text-[13px]">
            {inspection.files.map(file => <li key={file}><code>{file}</code></li>)}
          </ul>
        ) : <p>{tx('workspace:managed.none')}</p>}
        {!!inspection.userSources.length && <div className="flex flex-wrap items-baseline gap-x-2 text-[13px]">
          <span className="text-muted-foreground">{tx('workspace:managed.userSources')}</span>
          {inspection.userSources.map(path => <code key={path}>{path}</code>)}
        </div>}
      </div>
      {!!inspection.missingSetup.length && <div className="grid gap-1 text-sm text-warning-foreground wrap-anywhere">
        <span className="font-medium">{tx('workspace:managed.missingSetup')}</span>
        <ul className="m-0 ps-5">{inspection.missingSetup.map(reason => <li key={reason}>{reason}</li>)}</ul>
      </div>}
      {(inspection.pythonOmitted || inspection.pluginManifests.length > 0 || inspection.reviewHooks || inspection.reviewMcp) && (
        <ul className="m-0 grid gap-1 border-t border-border pt-3 pl-4 text-[13px] leading-5 text-muted-foreground list-disc">
          {inspection.pythonOmitted && <li>{tx('workspace:managed.python')}</li>}
          {!!inspection.pluginManifests.length && <li>{tx('workspace:managed.plugin')}</li>}
          {(inspection.reviewHooks || inspection.reviewMcp || !!inspection.pluginManifests.length) && <li>{tx('workspace:managed.trust')}</li>}
        </ul>
      )}
      {(page === 'add' || !item.templateEligible) && (
        <label className="flex items-start gap-2 text-sm">
          <Checkbox checked={reviewed} onCheckedChange={(v) => setReviewed(v === true)} />
          {tx('workspace:managed.review')}
        </label>
      )}
    </div>
  );
  const reviewing = page === 'add' && !blank && !!inspection && !!row?.templateEligible;
  const destination = parent?.path ?? '~/rustx/workspaces';
  const add = tx('workspace:workspace-navigation.add-workspace');
  const unregister = tx('workspace:workspace-navigation.unregister');
  const title = {
    manage: tx('workspace:managed.manage'),
    details: tx('workspace:managed.details'),
    add,
    lookup: tx('workspace:managed.lookup'),
    delete: tx('workspace:managed.delete'),
    unregister,
  };
  const dismiss = () => {
    if (!busy) {
      if (panel) go('manage');
      else close();
    }
  };
  return (
    <>
      {panel && (
        <section className="primary-page overflow-y-auto" aria-label={title.manage}>
          <div className="@container mx-auto flex w-full max-w-4xl flex-col gap-4 px-4 py-6 wrap-anywhere sm:px-8 sm:py-9">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <Button variant="ghost" onClick={close}>
                {tx('workspace:managed.back')}
              </Button>
              <Button variant="ghost" onClick={() => go('lookup')}>
                {title.lookup}
              </Button>
            </div>
            <CatalogHeader
              title={title.manage}
              titleRef={focusTitle}
              query={query}
              onQuery={setQuery}
              searchLabel={tx('workspace:managed.search')}
              onRefresh={() => associations.refresh()}
              refreshDisabled={busy}
            >
              <Button
                onClick={() => {
                  setBlank(!eligible.length);
                  go('add', eligible[0]?.id);
                }}
              >
                {add}
              </Button>
            </CatalogHeader>
            <div className="flex flex-wrap items-center justify-between gap-2">
              <Tabs value={templates ? 'templates' : 'all'} onValueChange={(v) => setTemplates(v === 'templates')}>
                <TabsList>
                  <TabsTab value="all">
                    {tx('workspace:managed.workspaces')} {rows.length}
                  </TabsTab>
                  <TabsTab value="templates">
                    {tx('workspace:managed.templates')} {eligible.length}
                  </TabsTab>
                </TabsList>
              </Tabs>
              <div className="max-w-full sm:w-56">
                <Choice label={tx('workspace:managed.origin')} value={origin} items={origins} change={setOrigin} />
              </div>
            </div>
            {!filtered.length && <p>{tx('workspace:managed.empty')}</p>}
            <div className="divide-y">
              {filtered.map((item) => (
                <div key={item.id} className="flex flex-wrap items-center justify-between gap-2 py-3">
                  {identity(item)}
                  <div className="flex flex-wrap gap-2">
                    <Button variant="ghost" onClick={() => go('details', item.id)}>
                      {tx(templates ? 'workspace:managed.inspect' : 'workspace:managed.details')}
                    </Button>
                    <Button
                      variant="outline"
                      disabled={!!item.removing}
                      onClick={() => {
                        if (templates) {
                          setBlank(false);
                          go('add', item.id);
                        } else {
                          close();
                          request.select(item.id);
                        }
                      }}
                    >
                      {tx(templates ? 'workspace:managed.use' : 'workspace:managed.new')}
                    </Button>
                  </div>
                </div>
              ))}
            </div>
          </div>
        </section>
      )}
      {page === 'parent' ? (
        <WorkspaceFolderDialog host={host} scope={scope} added={added} close={() => go('add')} chooseParent={folder => {
          setParent(folder);
          go('add');
        }} />
      ) : page === 'existing' ? (
        <WorkspaceFolderDialog host={host} scope={scope} added={added} close={dismiss} />
      ) : (
        page !== 'manage' && (
          <Modal
            open
            title={title[page]}
            closeLabel={tx('workspace:workspace-navigation.close-dialog')}
            onClose={dismiss}
            className="w-lg! max-w-full"
            footer={page === 'add' ? <>
              {(reviewing || requests.size > 0) && (
                <Button variant="ghost" size="sm" disabled={busy} onClick={() => go(reviewing ? 'add' : 'lookup')}>
                  {reviewing ? tx('workspace:managed.back') : title.lookup}
                </Button>
              )}
              {!blank && !inspection && row?.templateEligible ? (
                <Button disabled={busy || !name.trim() || !!row.removing} onClick={() => inspect(row)}>
                  {tx('workspace:managed.inspect')}
                </Button>
              ) : (
                <Button disabled={busy || !name.trim() || (!blank && (!row?.templateEligible || !!row.removing || !inspection || !reviewed))}
                  onClick={create}>
                  {tx('workspace:managed.create')}
                </Button>
              )}
            </> : undefined}
          >
            <fieldset disabled={busy} className="m-0 flex min-w-0 flex-col gap-4 border-0 p-0">
              {reviewing && (
                <>
                  <div className="grid min-w-0 gap-2 wrap-anywhere">
                    <h3 tabIndex={-1} ref={focusTitle} className="w-fit rounded-sm text-base font-semibold">{name.trim()}</h3>
                    <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1 text-sm">
                      <dt className="text-muted-foreground">{tx('workspace:managed.destination')}</dt>
                      <dd><code className="text-[13px]">{destination}</code></dd>
                      <dt className="text-muted-foreground">{tx('workspace:managed.source')}</dt>
                      <dd>{row.displayName} <code className="text-[13px] text-muted-foreground wrap-anywhere">{row.displayPath}</code></dd>
                    </dl>
                  </div>
                  {preview(row)}
                </>
              )}
              {page === 'add' && !reviewing && (
                <>
                  <Tabs
                    value={blank ? 'blank' : 'template'}
                    onValueChange={(v) => {
                      setBlank(v === 'blank');
                      go(v === 'existing' ? 'existing' : 'add');
                    }}
                  >
                    <TabsList className="grid w-full grid-cols-3 *:data-[slot=tabs-tab]:h-full *:data-[slot=tabs-tab]:min-h-8 *:data-[slot=tabs-tab]:whitespace-normal" size="sm">
                      <TabsTab value="template">{tx('workspace:managed.template')}</TabsTab>
                      <TabsTab value="blank" aria-label={tx('workspace:managed.blank')}>{tx('workspace:managed.blankTab')}</TabsTab>
                      <TabsTab value="existing">{tx('workspace:managed.existing')}</TabsTab>
                    </TabsList>
                  </Tabs>
                  <label className="grid gap-2 font-medium">
                    {tx('workspace:managed.name')}
                    <Input ref={focusRestoredName} data-modal-autofocus="" maxLength={48} value={name} onChange={(e) => setName(e.target.value)} />
                  </label>
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="grid min-w-0 gap-1">
                      <span className="font-medium">{tx('workspace:managed.destination')}</span>
                      <code className="wrap-anywhere text-[13px] text-muted-foreground">{destination}</code>
                    </div>
                    <Button variant="outline" size="sm" onClick={() => go('parent')}>{tx('workspace:managed.choose')}</Button>
                  </div>
                  {!blank && (
                    <div className="grid min-w-0 gap-2">
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <span className="font-medium">{tx('workspace:managed.source')}</span>
                        <Button variant="ghost" size="sm" onClick={() => {
                          setTemplates(true);
                          go('manage');
                        }}>
                          {tx('workspace:managed.manageTemplates')}
                        </Button>
                      </div>
                      {eligible.length ? (
                        <Choice
                          label={tx('workspace:managed.source')}
                          value={row?.templateEligible ? row.id : ''}
                          change={(id) => go('add', id)}
                          items={new Map(eligible.map((w) => [w.id, w.displayName]))}
                        />
                      ) : <p>{tx('workspace:managed.noTemplates')}</p>}
                      {row?.templateEligible && <code className="text-[13px] text-muted-foreground wrap-anywhere">{row.displayPath}</code>}
                    </div>
                  )}
                </>
              )}
              {page === 'lookup' && (
                <>
                  {requests.size > 1 && <Choice
                    label={tx('workspace:managed.requests')}
                    value={pending?.operationId ?? ''}
                    items={new Map(Array.from(requests, ([id, input]) => [id, input.displayName + ' · ' + id]))}
                    change={selectOperation}
                  />}
                  <label className="grid gap-2">
                    {tx('workspace:managed.operation')}
                    <Input
                      value={operation}
                      onChange={(e) => selectOperation(e.target.value)}
                    />
                  </label>
                  <Button disabled={!operation.trim()} onClick={lookup}>
                    {tx('workspace:managed.lookup')}
                  </Button>
                  {resume && pending && (
                    <Button variant="outline" onClick={() => submit(pending)}>
                      {tx('workspace:managed.resume', { p0: pending.displayName })}
                    </Button>
                  )}
                </>
              )}
              {page === 'details' && row && (
                <>
                  {identity(row)}
                  <Button variant="outline" disabled={!!row.removing} onClick={() => inspect(row)}>{tx('workspace:managed.inspect')}</Button>
                  {preview(row)}
                  {row.templateEligible && <p>{tx('workspace:managed.stopNote')}</p>}
                  <div className="flex flex-wrap gap-2">
                    <Button
                      variant="outline"
                      disabled={!!row.removing || (!row.templateEligible && (!inspection || !reviewed))}
                      onClick={() => update(row)}
                    >
                      {tx(row.templateEligible ? 'workspace:managed.stop' : 'workspace:managed.publish')}
                    </Button>
                    {row.templateEligible && (
                      <Button
                        disabled={!!row.removing}
                        onClick={() => {
                          setBlank(false);
                          go('add', row.id);
                        }}
                      >
                        {tx('workspace:managed.use')}
                      </Button>
                    )}
                    <Button variant="ghost" onClick={() => go('unregister')}>
                      {unregister}
                    </Button>
                    {row.managed && (
                      <Button variant="destructive-outline" onClick={() => go('delete')}>
                        {title.delete}
                      </Button>
                    )}
                  </div>
                </>
              )}
              {(page === 'delete' || page === 'unregister') && row && (
                <>
                  {identity(row)}
                  <p>
                    {page === 'delete'
                      ? tx(row.id === active ? 'workspace:managed.active' : 'workspace:managed.danger')
                      : tx(
                          'workspace:workspace-navigation.only-the-navigation-registration-is-removed-sessions-cwd-history',
                        )}
                  </p>
                  <Button
                    variant="destructive"
                    disabled={page === 'delete' && (!row.managed || row.id === active)}
                    onClick={() => remove(row)}
                  >
                    {title[page]}
                  </Button>
                </>
              )}
              {page !== 'add' && (
                <Button
                  variant="ghost"
                  onClick={() => go(page === 'lookup' ? 'add' : page === 'details' ? 'manage' : 'details')}
                >
                  {tx('workspace:managed.back')}
                </Button>
              )}
            </fieldset>
            {busy && <p role="status">{tx('workspace:managed.busy')}</p>}
            {error && (
              <p role="alert" className="text-destructive-foreground">
                {error}
              </p>
            )}
          </Modal>
        )
      )}
    </>
  );
}
