import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { AlertCircleIcon, WebhookIcon, EllipsisIcon, PlusIcon, PencilIcon, CopyIcon, FileTextIcon, Trash2Icon } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Menu, MenuTrigger, MenuPopup, MenuItem, MenuSeparator } from '@/components/ui/menu';
import { Switch } from '@/components/ui/switch';
import { Modal } from '../../presentation/primitives/Modal';
import { bindToolCatalog } from '../tool-catalog';
import { HookEditor } from './HookEditor';
import type { CatalogRule, HookRule, HookAction, WorkspaceHookGrant } from '../../../../protocol/app-server/v97';
import type { AppServerClient } from '../../client/app-server';
import { RpcFailure } from '../../client/errors';
import { useTranslation } from '../../locale/react';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Badge } from '@/components/ui/badge';
import { Empty, EmptyDescription, EmptyMedia, EmptyTitle } from '@/components/ui/empty';
import { SegmentedControl, SegmentedControlItem } from '@/components/ui/segmented-control';
import { CatalogGroup, CatalogItem } from '../../presentation/catalog/CatalogItem';
import { CatalogViewSwitch, type CatalogView } from '../../presentation/catalog/CatalogControls';
import { catalogCss } from '../../presentation/catalog/catalogCss';
import { CatalogHeader } from '../../presentation/catalog/CatalogHeader';
import { CatalogListSkeleton } from '../../presentation/primitives/Skeleton';

interface Props {
  client: AppServerClient;
  session?: { id: string; cwd: string };
}
type Owner = { targetKey: string; generation: number; available: boolean; refresh: number };
type Read = { owner: Owner; rules: CatalogRule[] } | { owner: Owner; failed: true; diagnostic?: string };
type Editor = { rule?: HookRule; original?: CatalogRule };
type Dialog =
  { kind: 'source' | 'delete'; row: CatalogRule } | { kind: 'authorize'; row: CatalogRule; rule: HookRule; grant: WorkspaceHookGrant };
type StatusFilter = 'all' | 'active' | 'disabled';

function switchedOn(row: CatalogRule) {
  return row.status === 'active' || row.status === 'verification_required' || row.status === 'handler_unavailable';
}

export function HooksPage({ client, session }: Props) {
  const tx = useTranslation();
  const transport = useSyncExternalStore(client.subscribe, client.getSnapshot);
  const [scope, setScope] = useState<'user' | 'workspace'>(session ? 'workspace' : 'user');
  const [view, setView] = useState<CatalogView>('cards');
  const [query, setQuery] = useState('');
  const [statusFilter, setStatusFilter] = useState<StatusFilter>('all');
  const [refresh, setRefresh] = useState(0);
  const [read, setRead] = useState<Read>();
  const sessionId = session?.id;
  const directory = session?.cwd;
  const available = transport.connection === 'connected' && (scope === 'user' || (!!sessionId && !!directory));
  const targetKey = JSON.stringify([
    transport.endpoint,
    transport.authorityRevision,
    scope,
    scope === 'workspace' ? [sessionId, directory] : undefined,
  ]);
  const owner = useMemo(
    () => ({ targetKey, generation: transport.generation, available, refresh }),
    [targetKey, transport.generation, available, refresh],
  );
  const catalog = useMemo(() => bindToolCatalog({
    client, host: () => undefined,
    clientDirectory: scope === 'workspace' ? directory : undefined,
    executionSession: scope === 'workspace' && sessionId && directory ? {id: sessionId, cwd: directory} : undefined,
  }).scope, [client, scope, directory, sessionId, transport.generation, transport.authorityRevision, transport.endpoint]);
  const capabilities = sessionId ? transport.views[sessionId]?.snapshot?.capabilities : undefined;
  const toolIds = useMemo(
    () => [
      ...new Set(
        [...(capabilities?.available_tools ?? []), ...(capabilities?.configured_tools ?? []), ...(capabilities?.tools ?? [])].map(
          (tool) => tool.id,
        ),
      ),
    ],
    [capabilities],
  );
  const active = useRef(owner);
  active.current = owner;
  useEffect(() => {
    if (!available) return;
    const abort = new AbortController();
    const current = () => !abort.signal.aborted && active.current === owner;
    const params = scope === 'user' ? { target: { kind: 'user' as const } }
      : { target: { kind: 'workspace' as const, directory: directory! }, execution_session: sessionId };
    void client.request({ method: 'hooks/list', params }, 'hook_catalog', undefined, current, abort.signal)
      .then(({ rules }) => { if (current()) setRead({ owner, rules }); },
        error => {
          if (current()) setRead({ owner, failed: true, diagnostic: error instanceof RpcFailure && error.error.data?.kind === 'invalid_params'
            ? error.error.message.slice(0, 512).replace(/[\u0000-\u001f\u007f]/g, ' ') : undefined });
        });
    return () => abort.abort();
  }, [client, scope, sessionId, directory, owner, available]);
  const data = read?.owner === owner ? read : undefined;
  const rules = data && !('failed' in data) ? data.rules : undefined;
  const needle = query.trim().toLocaleLowerCase();
  const filteredRules = useMemo(() => {
    if (!rules) return [];
    return rules.filter((rule) => {
      if (statusFilter === 'active' && !switchedOn(rule)) return false;
      if (statusFilter === 'disabled' && switchedOn(rule)) return false;
      if (!needle) return true;
      return [
        rule.id,
        rule.phase,
        tx(`resources:hooks.${rule.phase}`),
        rule.handler,
        tx(`resources:hooks.${rule.handler}`),
        rule.tool_id ?? '',
        rule.source_file,
        tx(`resources:hooks.${rule.status}`),
      ].some((field) => field.toLocaleLowerCase().includes(needle));
    });
  }, [rules, statusFilter, needle, tx]);

  const [state, setState] = useState<{ owner: Owner; editor?: Editor; dialog?: Dialog; pending?: string; error?: string }>({ owner });
  if (state.owner !== owner)
    setState({
      owner,
      ...(state.editor && state.owner.targetKey === targetKey ? { editor: state.editor, error: tx('resources:hooks.failed') } : {}),
    });
  const { editor, dialog, pending, error } = state;
  const busy = pending !== undefined;
  const params =
    scope === 'user'
      ? { target: { kind: 'user' as const } }
      : { target: { kind: 'workspace' as const, directory: directory! }, execution_session: sessionId };
  const label = scope === 'user' ? tx('resources:hooks.user') : [tx('resources:scope.workspace'), directory].join(' · ');
  const close = () => setState({ owner });
  const dismiss = () => {
    if (!busy) setState({ owner, editor });
  };
  const current = () => active.current === owner;
  function failure() {
    if (current()) setState({ owner, editor, dialog, error: tx('resources:hooks.failed') });
  }
  async function open(row: CatalogRule, mode: 'edit' | 'copy' | 'authorize') {
    setState({ owner, pending: row.id });
    try {
      const { rule, revision, grant } = await client.request(
        { method: 'hooks/read', params: { ...params, id: row.id } },
        'hook_detail',
        undefined,
        current,
      );
      if (!current()) return;
      if (revision !== row.revision || rule.id !== row.id) return failure();
      if (mode === 'authorize') {
        if (!grant)
          return setState({
            owner,
            error: tx(rule.handler.type === 'command' ? 'resources:hooks.noGrant' : 'resources:hooks.noContract'),
          });
        setState({ owner, dialog: { kind: mode, row, grant, rule } });
      } else setState({ owner, editor: mode === 'copy' ? { rule: { ...rule, id: rule.id + '-copy' } } : { rule, original: row } });
    } catch {
      failure();
    }
  }
  async function write(id: string, expected_revision: string, action: HookAction) {
    setState({ owner, editor, dialog, pending: id });
    try {
      await client.request(
        { method: 'hooks/write', params: { ...params, id, expected_revision, action } },
        'hook_written',
        undefined,
        current,
      );
      if (current()) {
        close();
        setRefresh((value) => value + 1);
      }
    } catch {
      failure();
    }
  }
  function toggle(row: CatalogRule) {
    if (row.source === 'workspace' && ['missing_grant', 'target_changed'].includes(row.status)) {
      void open(row, 'authorize');
    } else void write(row.id, row.revision, { kind: 'set_enabled', enabled: !switchedOn(row) });
  }
  const feedback = error && (
    <Alert variant="error" role="alert">
      <AlertTitle>{error}</AlertTitle>
    </Alert>
  );
  return (
    <section className={`primary-page ${catalogCss.surface}`} aria-label={tx('resources:hooks.title')} data-resource-module="hooks">
      <div className={catalogCss.library} key={editor ? 'editor' : 'catalog'}>
        {editor ? (
          <HookEditor
            catalog={catalog}
            toolIds={toolIds}
            available={available}
            initial={editor.rule}
            editing={!!editor.original}
            scope={label}
            busy={busy}
            error={!dialog ? error : undefined}
            close={close}
            save={(rule) => void write(rule.id, editor.original?.revision ?? '', { kind: 'save', rule })}
            remove={() => {
              if (editor.original) setState({ owner, editor, dialog: { kind: 'delete', row: editor.original } });
            }}
          />
        ) : (
          <>
            <CatalogHeader
              title={tx('resources:hooks.title')}
              query={query}
              onQuery={setQuery}
              refreshLabel={tx('resources:hooks.refresh')}
              refreshDisabled={!available || busy}
              onRefresh={() => setRefresh((value) => value + 1)}
            >
              <Button disabled={!rules || busy} onClick={() => setState({ owner, editor: {} })}>
                <PlusIcon />
                {tx('resources:hooks.new')}
              </Button>
            </CatalogHeader>
            {!dialog && feedback}

            <div className={catalogCss.controls}>
              <div className={catalogCss.controlsLeft}>
                <div className={catalogCss.tabs} role="group" aria-label={tx('resources:scope.label')}>
                  {(['user', 'workspace'] as const).map((value) => (
                    <button
                      key={value}
                      className={catalogCss.tab}
                      type="button"
                      disabled={busy}
                      aria-pressed={scope === value}
                      onClick={() => setScope(value)}
                    >
                      {tx(value === 'user' ? 'resources:hooks.user' : 'resources:scope.workspace')}
                    </button>
                  ))}
                </div>
                {scope === 'workspace' && directory && (
                  <Badge variant="outline" size="sm" title={directory} className="max-w-[260px] truncate font-mono">
                    {directory}
                  </Badge>
                )}
              </div>
              <div className={catalogCss.controlsRight}>
                <SegmentedControl size="sm" role="group" aria-label={tx('resources:hooks.filter-status')}>
                  {(['all', 'active', 'disabled'] as const).map((filter) => (
                    <SegmentedControlItem
                      key={filter}
                      type="button"
                      aria-pressed={statusFilter === filter}
                      onClick={() => setStatusFilter(filter)}
                    >
                      {tx(
                        filter === 'all'
                          ? 'resources:hooks.filter-all'
                          : filter === 'active'
                            ? 'resources:hooks.active'
                            : 'resources:hooks.filter-disabled',
                      )}
                    </SegmentedControlItem>
                  ))}
                </SegmentedControl>
                <CatalogViewSwitch view={view} onChange={setView} />
              </div>
            </div>

            {!available || (data && 'failed' in data) ? (
              <Alert variant="error" role="status">
                <AlertCircleIcon className="size-4" aria-hidden="true" />
                <AlertTitle>{tx('resources:hooks.unavailable')}</AlertTitle>
                {data && 'failed' in data && data.diagnostic && (
                  <AlertDescription className="break-words font-mono text-xs">{data.diagnostic}</AlertDescription>
                )}
              </Alert>
            ) : !rules ? (
              <CatalogListSkeleton label={tx('resources:loading')} />
            ) : rules.length === 0 ? (
              <Empty role="status">
                <EmptyMedia variant="icon">
                  <WebhookIcon className="size-5" aria-hidden="true" />
                </EmptyMedia>
                <EmptyTitle>{tx('resources:hooks.empty')}</EmptyTitle>
              </Empty>
            ) : filteredRules.length === 0 ? (
              <Empty role="status">
                <EmptyMedia variant="icon">
                  <WebhookIcon className="size-5" aria-hidden="true" />
                </EmptyMedia>
                <EmptyTitle>{tx('resources:no-results')}</EmptyTitle>
                <EmptyDescription>{query.trim() || tx('resources:hooks.filter-status')}</EmptyDescription>
              </Empty>
            ) : (
              <CatalogGroup
                label={tx(scope === 'user' ? 'resources:hooks.user' : 'resources:scope.workspace')}
                count={filteredRules.length}
                view={view}
                empty={null}
              >
                {filteredRules.map((rule) => (
                  <CatalogItem
                    key={rule.id}
                    name={rule.id}
                    icon={<WebhookIcon className="size-5" aria-hidden="true" />}
                    description={[tx(`resources:hooks.${rule.phase}`), rule.tool_id, tx(`resources:hooks.${rule.handler}`)]
                      .filter(Boolean)
                      .join(' · ')}
                    disabled={busy}
                    onOpen={() => void open(rule, 'edit')}
                    controls={
                      <>
                        <Switch
                          aria-label={rule.id}
                          title={tx(`resources:hooks.${rule.status}`)}
                          checked={switchedOn(rule)}
                          disabled={busy}
                          onCheckedChange={() => toggle(rule)}
                        />
                        <Menu>
                          <MenuTrigger
                            disabled={busy}
                            render={<Button variant="ghost" size="icon-sm" />}
                            aria-label={tx('resources:card.actions', { p0: rule.id })}
                          >
                            <EllipsisIcon />
                          </MenuTrigger>
                          <MenuPopup align="end">
                            <MenuItem onClick={() => void open(rule, 'edit')}>
                              <PencilIcon />
                              {tx('resources:card.edit')}
                            </MenuItem>
                            <MenuItem onClick={() => void open(rule, 'copy')}>
                              <CopyIcon />
                              {tx('resources:hooks.copy')}
                            </MenuItem>
                            <MenuItem onClick={() => setState({ owner, dialog: { kind: 'source', row: rule } })}>
                              <FileTextIcon />
                              {tx('resources:hooks.view')}
                            </MenuItem>
                            {rule.status === 'verification_required' && (
                              <MenuItem onClick={() => void open(rule, 'authorize')}>{tx('resources:hooks.review')}</MenuItem>
                            )}
                            <MenuSeparator />
                            <MenuItem variant="destructive" onClick={() => setState({ owner, dialog: { kind: 'delete', row: rule } })}>
                              <Trash2Icon />
                              {tx('resources:hooks.delete')}
                            </MenuItem>
                          </MenuPopup>
                        </Menu>
                      </>
                    }
                  >
                    {pending === rule.id ? (
                      <span role="status">{tx('resources:loading')}</span>
                    ) : (
                      rule.status !== 'active' &&
                      rule.status !== 'disabled' && (
                        <span className="text-xs text-warning-foreground">{tx(`resources:hooks.${rule.status}`)}</span>
                      )
                    )}
                  </CatalogItem>
                ))}
              </CatalogGroup>
            )}
          </>
        )}
      </div>
      {dialog && (
        <Modal
          open
          onClose={dismiss}
          closeLabel={tx('resources:close')}
          title={
            dialog.kind === 'source'
              ? tx('resources:hooks.source')
              : dialog.kind === 'delete'
                ? tx('resources:hooks.remove', { p0: dialog.row.id })
                : tx('resources:hooks.authorize')
          }
          footer={
            <>
              <Button variant="outline" disabled={busy} onClick={dismiss}>
                {tx(dialog.kind === 'source' ? 'resources:close' : 'resources:cancel')}
              </Button>
              {dialog.kind === 'delete' && (
                <Button
                  variant="destructive"
                  disabled={busy}
                  onClick={() => void write(dialog.row.id, dialog.row.revision, { kind: 'delete' })}
                >
                  {tx('resources:hooks.delete')}
                </Button>
              )}
              {dialog.kind === 'authorize' && (
                <Button
                  disabled={busy}
                  onClick={() => void write(dialog.row.id, dialog.row.revision, { kind: 'authorize', grant: dialog.grant })}
                >
                  {tx('resources:hooks.allow')}
                </Button>
              )}
            </>
          }
        >
          <div className="grid min-w-0 gap-3 wrap-anywhere">
            <span>{label}</span>
            <code>{dialog.row.source_file}</code>
            {dialog.kind === 'authorize' && <HookReview rule={dialog.rule} />}
            {feedback}
          </div>
        </Modal>
      )}
    </section>
  );
}

function HookReview({ rule }: { rule: HookRule }) {
  const tx = useTranslation();
  const handler = rule.handler;
  const fields: [string, string][] = [
    [tx('resources:hooks.id'), rule.id],
    [tx('resources:hooks.phase'), tx(`resources:hooks.${rule.phase}`)],
  ];
  if (rule.phase === 'pre_tool_use' || rule.phase === 'post_tool_use') {
    fields.push([tx('resources:hooks.tool'), rule.tool_id ?? tx('resources:hooks.allTools')]);
  }
  if (handler.type === 'command') {
    fields.push([tx('resources:hooks.program'), handler.argv.map((arg) => JSON.stringify(arg)).join(' ')]);
    if (handler.cwd) fields.push([tx('resources:hooks.cwd'), handler.cwd]);
    if (handler.env && Object.keys(handler.env).length) fields.push([tx('resources:hooks.env'), JSON.stringify(handler.env, null, 2)]);
    if (handler.sensitive_env && Object.keys(handler.sensitive_env).length)
      fields.push([tx('resources:hooks.refs'), JSON.stringify(handler.sensitive_env, null, 2)]);
  } else {
    fields.push(
      [tx('resources:hooks.server'), handler.server],
      [tx('resources:hooks.remoteTool'), handler.tool],
      [tx('resources:hooks.arguments'), JSON.stringify(handler.arguments, null, 2)],
    );
  }
  fields.push([tx('resources:hooks.timeout'), rule.deadline_seconds]);
  return (
    <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-2 text-sm">
      {fields.map(([label, value]) => (
        <div className="contents" key={label}>
          <dt className="max-w-32 text-muted-foreground">{label}</dt>
          <dd className="whitespace-pre-wrap font-mono">{value}</dd>
        </div>
      ))}
    </dl>
  );
}
