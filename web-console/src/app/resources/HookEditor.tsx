import { useCallback, useMemo, useRef, useState } from 'react';
import { ChevronLeftIcon, ChevronRightIcon, PlusIcon, Trash2Icon } from 'lucide-react';
import { positiveSeconds } from '../../../../protocol/app-server/seconds';
import type { HookPhase, HookRule } from '../../../../protocol/app-server/v107';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Textarea } from '@/components/ui/textarea';
import { Badge } from '@/components/ui/badge';
import { Collapsible, CollapsiblePanel, CollapsibleTrigger } from '@/components/ui/collapsible';
import { SegmentedControl, SegmentedControlItem } from '@/components/ui/segmented-control';
import { EnumSelect } from '../../presentation/primitives/EnumSelect';
import { catalogCss } from '../../presentation/catalog/catalogCss';
import { useTranslation } from '../../locale/react';
import type { CatalogScope } from '../../client/tool-catalog';
import { useCatalogRead } from '../tool-catalog';
import { parseRequestParams } from '../settings/forms/request-params';
import { useNavigationGuard } from '../settings/forms/guard';

const phases: HookPhase[] = [
  'session_start',
  'user_prompt_submit',
  'before_model_request',
  'pre_tool_use',
  'post_tool_use',
  'stop',
  'after_run',
];
const field = 'grid min-w-0 gap-1.5 text-sm font-medium';
const pair = 'grid min-w-0 gap-4 @md:grid-cols-2';
function bindings(text: string, sensitive: boolean): Record<string, string> | undefined {
  const parsed = parseRequestParams(text);
  if (!parsed.ok) return undefined;
  const values = parsed.value;
  if (
    Object.entries(values).every(
      ([name, value]) =>
        /^[A-Za-z_][A-Za-z0-9_]*$/.test(name) && typeof value === 'string' && (!sensitive || /^\$[A-Za-z_][A-Za-z0-9_]*$/.test(value)),
    )
  )
    return values as Record<string, string>;
}
const json = (value: unknown) => JSON.stringify(value ?? {}, null, 2);

export function HookEditor({
  catalog,
  toolIds,
  available,
  initial,
  editing,
  scope,
  busy,
  error,
  close,
  save,
  remove,
}: {
  catalog: CatalogScope;
  toolIds: string[];
  available: boolean;
  initial?: HookRule;
  editing: boolean;
  scope: string;
  busy: boolean;
  error?: string;
  close: () => void;
  save: (rule: HookRule) => void;
  remove: () => void;
}) {
  const tx = useTranslation();
  const { guard, reportSurface } = useNavigationGuard();
  const [dirty, setDirty] = useState(false);
  const register = useCallback(
    (form: HTMLFormElement | null) => {
      if (!form || !dirty) return;
      reportSurface(form, true);
      return () => reportSurface(form, false);
    },
    [reportSurface, dirty],
  );
  const local = initial?.handler.type === 'command' ? initial.handler : undefined;
  const remote = initial?.handler.type === 'mcp_tool' ? initial.handler : undefined;
  const [draft, setDraft] = useState(() => ({
    id: initial?.id ?? '',
    phase: initial?.phase ?? 'pre_tool_use',
    tool: initial?.tool_id ?? '',
    method: initial?.handler.type ?? 'command',
    program: local?.argv[0] ?? '',
    args: local?.argv.slice(1).map((value, key) => ({ key, value })) ?? [],
    cwd: local?.cwd ?? '',
    env: json(local?.env),
    refs: json(local?.sensitive_env),
    server: remote?.server ?? '',
    remoteTool: remote?.tool ?? '',
    arguments: json(remote?.arguments),
    timeout: initial?.deadline_seconds ?? '2',
  }));
  const next = useRef(draft.args.length);
  const [advanced, setAdvanced] = useState(false);
  const [problem, setProblem] = useState<{ name: string; reason?: string }>();
  function update(change: Partial<typeof draft>) {
    setDirty(true);
    setDraft({ ...draft, ...change });
    setProblem(undefined);
  }
  const directory = useCatalogRead(catalog.sources);
  const servers = directory.status === 'ready' ? directory.value.filter((source) => source.kind === 'mcp') : [];
  const server = servers.find((source) => source.source_id === draft.server);
  const readTools = useMemo(() => server && catalog.source(server.source_id, server.scope), [catalog, server]);
  const listing = useCatalogRead(readTools);
  const listingBusy = directory.status === 'loading' || listing.status === 'loading';
  const command = draft.method === 'command';
  const tools = draft.phase === 'pre_tool_use' || draft.phase === 'post_tool_use';
  function submit(form: HTMLFormElement) {
    function reject(name: string, reason?: string) {
      setProblem({ name, reason });
      if (name !== 'arguments') setAdvanced(true);
      requestAnimationFrame(() => form.querySelector<HTMLElement>(`[name="${name}"]`)?.focus());
    }
    const timeout = positiveSeconds(draft.timeout, 9_223_372_036_854_775_807n);
    if (!timeout) return reject('timeout');
    const base = {
      id: draft.id,
      enabled: editing ? initial?.enabled : true,
      phase: draft.phase,
      deadline_seconds: timeout,
      tool_id: tools && draft.tool ? draft.tool : undefined,
    };
    if (!command) {
      const args = parseRequestParams(draft.arguments);
      if (!args.ok) return reject('arguments', args.error.kind);
      save({ ...base, handler: { type: 'mcp_tool', server: draft.server, tool: draft.remoteTool, arguments: args.value } });
      return;
    }
    const env = bindings(draft.env, false);
    if (!env) return reject('env');
    const sensitive_env = bindings(draft.refs, true);
    if (!sensitive_env || Object.keys(env).some((key) => Object.hasOwn(sensitive_env, key))) return reject('refs');
    save({
      ...base,
      handler: {
        type: 'command',
        argv: [draft.program, ...draft.args.map((arg) => arg.value)],
        cwd: draft.cwd || undefined,
        env,
        sensitive_env,
      },
    });
  }
  function input(name: 'program' | 'tool' | 'cwd' | 'server' | 'remoteTool' | 'timeout' | 'id', placeholder?: string) {
    return (
      <label className={field}>
        {tx(`resources:hooks.${name}`)}
        <Input
          className="font-mono"
          name={name}
          aria-invalid={problem?.name === name}
          list={
            name === 'tool' ? 'hook-tools' : name === 'server' ? 'hook-servers' : name === 'remoteTool' ? 'hook-targets' : undefined
          }
          onFocus={name === 'server' && available ? () => void catalog.sources.load() : undefined}
          value={draft[name]}
          placeholder={placeholder}
          required={name !== 'tool' && name !== 'cwd'}
          readOnly={name === 'id' && editing}
          pattern={name === 'id' ? '[A-Za-z0-9._\\-]{1,128}' : undefined}
          {...(name === 'timeout' ? { type: 'number', min: '0.001', step: '0.001' } : {})}
          onChange={(e) => update({ [name]: e.target.value })}
        />
        {name === 'timeout' && problem?.name === name && (
          <span role="alert" className="text-destructive-foreground">
            {tx('resources:hooks.invalidTimeout')}
          </span>
        )}
      </label>
    );
  }
  function area(name: 'arguments' | 'env' | 'refs') {
    const reason = problem?.reason;
    return (
      <label className={field}>
        {tx(`resources:hooks.${name}`)}
        <Textarea
          aria-label={tx(`resources:hooks.${name}`)}
          name={name}
          rows={3}
          controlClassName="font-mono"
          value={draft[name]}
          aria-invalid={problem?.name === name}
          onChange={(e) => update({ [name]: e.target.value })}
        />
        {problem?.name === name && (
          <span role="alert" className="text-destructive-foreground">
            {tx(
              reason === 'inexact_number'
                ? 'resources:hooks.inexact'
                : reason === 'duplicate_key'
                  ? 'resources:hooks.duplicate'
                  : name === 'arguments'
                    ? 'resources:hooks.invalid'
                    : 'resources:hooks.bindings',
            )}
          </span>
        )}
      </label>
    );
  }
  const cancel = () => guard(close);
  return (
    <form
      ref={register}
      className="w-full"
      onSubmit={(e) => {
        e.preventDefault();
        submit(e.currentTarget);
      }}
    >
      <div className="mx-auto grid max-w-xl gap-6">
        <header>
          <Button type="button" variant="ghost" size="sm" disabled={busy} onClick={cancel}>
            <ChevronLeftIcon />
            {tx('resources:hooks.title')}
          </Button>
          <div className="mt-4 flex flex-wrap items-center gap-2">
            <h1 className={catalogCss.pageTitle}>{tx(editing ? 'resources:hooks.edit' : 'resources:hooks.new')}</h1>
            <Badge variant="outline" className="max-w-full truncate" title={scope}>
              {scope}
            </Badge>
          </div>
        </header>
        <fieldset disabled={busy} className="m-0 grid min-w-0 gap-4 border-0 p-0">
          {input('id', 'review-bash')}
          <div className={pair}>
            <div className={field}>
              {tx('resources:hooks.phase')}
              <EnumSelect
                label={tx('resources:hooks.phase')}
                disabled={busy}
                value={draft.phase}
                options={phases.map((value) => ({ value, label: tx(`resources:hooks.${value}`) }))}
                onChange={(phase) => update({ phase })}
              />
            </div>
            {tools && (
              <>
                {input('tool', tx('resources:hooks.allTools') + ' · builtin:bash')}
                <datalist id="hook-tools">
                  {toolIds.map((id) => (
                    <option key={id} value={id} />
                  ))}
                </datalist>
              </>
            )}
          </div>
          <div className={field}>
            {tx('resources:hooks.handler')}
            <SegmentedControl role="group" aria-label={tx('resources:hooks.handler')}>
              {(['command', 'mcp_tool'] as const).map((method) => (
                <SegmentedControlItem
                  type="button"
                  key={method}
                  aria-pressed={draft.method === method}
                  onClick={() => update({ method })}
                >
                  {tx(`resources:hooks.${method}`)}
                </SegmentedControlItem>
              ))}
            </SegmentedControl>
          </div>
          {command ? (
            <div className="grid min-w-0 gap-2">
              {input('program', './scripts/review-bash')}
              {draft.args.map(({ value, key }, i) => (
                <div key={key} className="flex items-center gap-2">
                  <Textarea
                    rows={1}
                    className="min-h-8 font-mono max-sm:min-h-9"
                    aria-label={tx('resources:hooks.arg', { p0: String(i + 1) })}
                    value={value}
                    onChange={(e) => update({ args: draft.args.map((a) => (a.key === key ? { key, value: e.target.value } : a)) })}
                  />
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon"
                    aria-label={tx('resources:hooks.drop', { p0: String(i + 1) })}
                    onClick={() => update({ args: draft.args.filter((a) => a.key !== key) })}
                  >
                    <Trash2Icon />
                  </Button>
                </div>
              ))}
              <Button
                type="button"
                variant="outline"
                className="justify-self-start"
                onClick={() => update({ args: [...draft.args, { key: next.current++, value: '' }] })}
              >
                <PlusIcon />
                {tx('resources:hooks.add')}
              </Button>
            </div>
          ) : (
            <>
              <div className={pair}>
                {input('server', 'audit')}
                {input('remoteTool', 'record')}
              </div>
              <datalist id="hook-servers">
                {servers.map((source) => (
                  <option key={source.source_id} value={source.source_id} />
                ))}
              </datalist>
              <datalist id="hook-targets">
                {listing.status === 'ready' && listing.value.tools.map((tool) => <option key={tool.name} value={tool.name} />)}
              </datalist>
              <div className="flex flex-wrap items-center gap-2">
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  disabled={!available || listingBusy || !draft.server}
                  onClick={async () => {
                    await catalog.sources.load();
                    const sources = catalog.sources.getSnapshot();
                    const selected =
                      sources.status === 'ready' &&
                      sources.value.find((source) => source.kind === 'mcp' && source.source_id === draft.server);
                    if (selected) await catalog.source(selected.source_id, selected.scope).load(true);
                  }}
                >
                  {tx(listingBusy ? 'resources:mcp.tools-loading' : 'resources:plugins.load-tools')}
                </Button>
                {(directory.status === 'failed' ||
                  (directory.status === 'ready' && draft.server && !server) ||
                  listing.status === 'failed' ||
                  (listing.status === 'ready' && listing.value.state !== 'listed')) && (
                  <span role="status" className="text-muted-foreground text-sm">
                    {tx('resources:mcp.tools-unavailable')}
                  </span>
                )}
                {listing.status === 'ready' && listing.value.state === 'listed' && (
                  <span role="status" className="text-muted-foreground text-sm">
                    {tx('resources:mcp.tools-count', { count: listing.value.tools.length })}
                  </span>
                )}
              </div>
              {area('arguments')}
            </>
          )}
          <Collapsible open={advanced} onOpenChange={setAdvanced}>
            <CollapsibleTrigger render={<Button type="button" variant="ghost" />}>
              <ChevronRightIcon className={advanced ? 'rotate-90' : ''} />
              {tx('resources:hooks.advanced')}
            </CollapsibleTrigger>
            <CollapsiblePanel>
              <div className="grid gap-4 py-3">
                {input('timeout')}
                {command && (
                  <>
                    {input('cwd')}
                    {area('env')}
                    {area('refs')}
                  </>
                )}
              </div>
            </CollapsiblePanel>
          </Collapsible>
        </fieldset>
        <footer className="sticky bottom-0 grid gap-2 border-t bg-background py-4">
          {error && (
            <span role="alert" className="text-destructive-foreground">
              {error}
            </span>
          )}
          <div className="flex flex-wrap justify-end gap-2">
            {editing && (
              <Button type="button" variant="destructive-outline" className="me-auto" disabled={busy || !available} onClick={remove}>
                {tx('resources:hooks.delete')}
              </Button>
            )}
            <Button type="button" variant="outline" disabled={busy} onClick={cancel}>
              {tx('resources:cancel')}
            </Button>
            <Button type="submit" disabled={busy || !available}>
              {tx('resources:hooks.save')}
            </Button>
          </div>
        </footer>
      </div>
    </form>
  );
}
