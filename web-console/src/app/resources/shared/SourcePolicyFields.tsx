import { Switch } from '@/components/ui/switch';
import { selectTools, setExposure, toggleSource } from './sourcePolicy';
import { useContext, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { ChevronDownIcon } from 'lucide-react';
import type { McpIcon, SourceExposure, SourcePolicyDocument, WorkflowToolSource } from '../../../../../protocol/app-server/v103';
import { Button } from '@/components/ui/button';
import { Collapsible, CollapsiblePanel, CollapsibleTrigger } from '@/components/ui/collapsible';
import { Input } from '@/components/ui/input';
import { useTranslation } from '../../../locale/react';
import { Choice } from '../../settings/primitives/aria';
import { UnitReset } from '../../settings/forms/bridge';
import { ResourceChoices } from '../subagents/ScopedChoices';
import type { CatalogRead } from '../../../client/tool-catalog';
import { useCatalogRead } from '../../tool-catalog';
import { CatalogIcon } from '../../../presentation/catalog/CatalogIcon';

export const disabledSourcePolicy: SourcePolicyDocument = { exposure: 'disabled', selection: 'all' };

type ToolOption = { name: string; description?: string; icons?: McpIcon[] };
export type SourceCatalogRead = CatalogRead<WorkflowToolSource>;

/** Edits one complete native policy. Only a nonempty exact selection crosses the edit boundary. */
export function SourcePolicyFields({ name, agent, value: authored, change, disabled, tools, catalog, toolDetails, resetAction, serverPage = false }: {
  name: string; agent: string; value?: SourcePolicyDocument; change: (policy: SourcePolicyDocument) => void;
  disabled?: boolean; tools?: readonly ToolOption[]; catalog?: SourceCatalogRead;
  serverPage?: boolean;
  resetAction?: ReactNode;
  toolDetails?: (tools: readonly ToolOption[]) => ReactNode;
}) {
  const tx = useTranslation();
  const reset = useContext(UnitReset);
  const listing = useCatalogRead(catalog);
  const request = useRef<AbortController | null>(null);
  useLayoutEffect(() => () => request.current?.abort(), [catalog]);
  const list = (refresh = false) => {
    request.current?.abort();
    const controller = new AbortController();
    request.current = controller;
    catalog?.load(refresh, controller.signal);
  };
  const value = authored ?? disabledSourcePolicy;
  const listed = listing.status === 'ready' && listing.value.state === 'listed' ? listing.value : undefined;
  const failed = listing.status === 'failed' || listing.status === 'ready' && !listed;
  const listedTools = listed?.tools ?? tools;
  const scope = value.selection === 'all' ? tx('resources:source-policy.all')
    : tx('resources:source-policy.exact-count', { count: value.selection.length });
  const catalogActions = catalog && <div className="flex min-w-0 flex-wrap items-center gap-2">
    {listed && <CatalogIcon icons={listed.server?.icons} />}
    {listing.status !== 'idle' && <span role="status" className={listed?.tools.length && !failed && listing.status === 'ready' ? 'sr-only' : 'text-xs text-muted-foreground'}>
      {tx(listing.status === 'loading' ? 'resources:subagents.loading-mcp-tools'
        : failed ? 'resources:subagents.mcp-tools-failed'
          : listed?.tools.length ? 'resources:source-policy.catalog-listed' : 'resources:subagents.mcp-empty')}
    </span>}
    <Button type="button" size="sm" variant="outline" disabled={listing.status === 'loading'} onClick={() => list(listing.status !== 'idle')}>
      {tx(failed ? 'resources:subagents.retry-mcp-tools' : listing.status === 'idle' ? 'resources:plugins.load-tools' : 'resources:refresh')}
    </Button>
  </div>;
  return <div className={serverPage ? 'grid min-w-0 divide-y divide-border' : 'grid gap-2 min-w-0'}>
    <Choice rowLabel={serverPage ? tx('resources:mcp.access-mode') : undefined} label={tx('resources:source-policy.exposure', { p0: agent, p1: name })} value={value.exposure}
      disabled={disabled} options={[
        ['direct', tx('resources:source-policy.direct')],
        ['code_mode', tx('resources:source-policy.code_mode')],
        ['disabled', tx('resources:source-policy.disabled')],
      ]} onChange={exposure => change(setExposure(value, exposure))} />
    {!name.startsWith('python:') && <label className="flex items-center justify-between gap-2 py-2">
      {tx('resources:source-policy.resources')}
      <Switch disabled={disabled} checked={value.resources ?? value.selection === 'all'}
        onCheckedChange={resources => change({ ...value, resources })} />
    </label>}
    <Collapsible onOpenChange={open => { if (!open) request.current?.abort(); }}>
      <CollapsibleTrigger render={<Button variant="ghost" size="sm" className={serverPage ? "group my-2 w-full justify-between px-0" : undefined} />} type="button"
        aria-label={tx('resources:source-policy.tools-for', { p0: name })}>
        {serverPage ? <>
          <span className="text-[13px]">{tx('resources:mcp.range')}</span>
          <span className="inline-flex items-center gap-2 px-2 text-[13px] text-muted-foreground"><span className={value.selection === 'all' ? "group-aria-expanded:hidden" : undefined}>{scope}</span>
            <ChevronDownIcon aria-hidden="true" className="group-aria-expanded:rotate-180" />
          </span>
        </> : <>{tx('resources:source-policy.tool-scope')} · {scope}<ChevronDownIcon aria-hidden="true" /></>}
      </CollapsibleTrigger>
      <CollapsiblePanel>
        <div className={serverPage ? 'grid min-w-0 grid-cols-1 gap-3 rounded-lg bg-muted p-3' : 'grid gap-2 pt-2'}>
          {!serverPage && catalogActions}
          <PolicySelection catalogActions={serverPage ? catalogActions : undefined} serverPage={serverPage} key={reset} name={name} value={value} change={change} disabled={disabled} tools={listedTools} />
          {toolDetails?.(listedTools ?? [])}
          {resetAction && <div className="border-t border-border pt-2">{resetAction}</div>}
        </div>
      </CollapsiblePanel>
    </Collapsible>
    {(!serverPage || value.selection !== 'all') && authored?.exposure === 'disabled' && <p className="m-0 pt-2 text-xs text-muted-foreground">{tx('resources:source-policy.retained')}</p>}
  </div>;
}

function PolicySelection({ name, value, change, disabled, tools, serverPage, catalogActions }: {
  catalogActions?: ReactNode;
  serverPage: boolean;
  name: string; value: SourcePolicyDocument; change: (policy: SourcePolicyDocument) => void;
  disabled?: boolean; tools?: readonly ToolOption[];
}) {
  const tx = useTranslation();
  const [choosingExact, setChoosingExact] = useState(false);
  const [rawName, setRawName] = useState('');
  const exact: readonly string[] = Array.isArray(value.selection) ? value.selection : [];
  const options = new Map<string, ToolOption>(tools?.map(tool => [tool.name, tool]));
  const overrides = new Map(Object.entries(value.tool_exposure ?? {}));
  for (const tool of [...exact, ...overrides.keys()]) {
    if (!options.has(tool)) options.set(tool, { name: tool, description: tools ? tx('resources:mcp.tool-not-listed') : undefined });
  }
  const saveOverrides = (selection: SourcePolicyDocument['selection']) => {
    const next = selectTools(value, selection);
    if (overrides.size) next.tool_exposure = Object.fromEntries(overrides);
    else delete next.tool_exposure;
    change(next);
  };
  const selectedTools = exact.filter(name => overrides.get(name) !== 'disabled');
  const setExact = ([first, ...rest]: string[]) => {
    const paused = new Set(value.resume_code_tools);
    const selection = new Set(first ? [first, ...rest] : []);
    for (const name of exact) {
      if (!selection.has(name) && (overrides.get(name) ?? value.exposure) === 'code_mode') paused.add(name);
    }
    for (const name of selection) {
      if (paused.delete(name)) overrides.set(name, 'code_mode');
      else if (overrides.get(name) === 'disabled') overrides.delete(name);
    }
    const next = { ...value };
    if (paused.size) next.resume_code_tools = [...paused];
    else delete next.resume_code_tools;
    if (first) {
      const selected = new Set([first, ...rest]);
      for (const key of overrides.keys()) if (!selected.has(key)) overrides.delete(key);
      const policy = selectTools(next, [first, ...rest]);
      if (overrides.size) policy.tool_exposure = Object.fromEntries(overrides);
      else delete policy.tool_exposure;
      change(policy);
    }
    else if (value.resources && exact.length) {
      change({ ...next, tool_exposure: Object.fromEntries(exact.map(name => [name, 'disabled' as const])) });
    } else if (value.exposure !== 'disabled') change(toggleSource(value, false));
  };
  const mode = choosingExact || Array.isArray(value.selection) ? 'exact' : 'all';
  const [extra, setExtra] = useState<string[]>([]);
  const names = mode === 'all' ? [...new Set([...options.keys(), ...extra])] : exact;
  const canAdd = !disabled && rawName.length > 0 && !names.includes(rawName);
  const add = () => {
    if (!canAdd) return;
    if (mode === 'all') setExtra([...extra, rawName]);
    else setExact([...selectedTools, rawName]);
    setRawName('');
  };
  const manual = <div className="flex flex-wrap gap-2 items-end">
    <label className="grid gap-1 text-xs font-medium min-w-0">{tx('resources:plugins.raw-tool')}
      <Input size="sm" autoCapitalize="none" spellCheck={false} autoCorrect="off" value={rawName} onChange={event => setRawName(event.target.value)} onKeyDown={event => {
        if (event.key === 'Enter') { event.preventDefault(); add(); }
      }} />
    </label>
    <Button type="button" size="sm" variant="outline" disabled={!canAdd} onClick={add}>
      {tx(mode === 'all' ? 'settings:tools-page.override' : 'resources:plugins.select-tool')}
    </Button>
  </div>;
  const override = (tool: string) => <Choice<SourceExposure | ''> key={tool} hideLabel={serverPage && mode === 'exact'} rowLabel={serverPage && mode === 'all' ? tool : undefined} label={tx('settings:tools-page.exposure', { name: tool })}
      disabled={disabled} value={overrides.get(tool) ?? ''} options={[
        ['', tx('settings:tools-page.follow', { value: tx(`resources:source-policy.${value.exposure}`) })],
        ['direct', tx('resources:source-policy.direct')], ['code_mode', tx('resources:source-policy.code_mode')],
        ['disabled', tx('resources:source-policy.disabled')],
      ]} onChange={next => {
        if (next) overrides.set(tool, next);
        else overrides.delete(tool);
        saveOverrides(value.selection);
      }} />;
  return <fieldset className="m-0 grid min-w-0 grid-cols-1 gap-2 border-0 p-0" disabled={disabled}>
    <legend className="sr-only">{tx('resources:source-policy.tools-for', { p0: name })}</legend>
    <div className={serverPage ? "flex min-w-0 flex-wrap items-center justify-between gap-2" : undefined}>
      <Choice hideLabel={serverPage} label={tx('settings:controls.selection')} value={mode} disabled={disabled}
        options={[
          ['all', tx('resources:source-policy.all')],
          ['exact', tx('resources:mcp.selected-tools')],
        ]} onChange={next => {
          setChoosingExact(next === 'exact');
          if (next === 'all' && value.selection !== 'all') change(selectTools(value, 'all'));
        }} />
      {catalogActions}
    </div>
    {mode === 'all' ? <p className="m-0 text-xs text-muted-foreground">{tx(serverPage ? 'resources:mcp.all-access' : 'resources:mcp.all-tools')}</p> : <>
      {value.selection === 'all' && <p className="m-0 text-xs text-muted-foreground">{tx('resources:source-policy.exact-draft')}</p>}
      {!!options.size && <ResourceChoices compactTools selectedControl={serverPage ? override : undefined} label={tx('resources:subagents.mcp-tool-list', { p0: name })}
        options={[...options.values()]} selected={selectedTools} change={setExact} />}
    </>}
    {serverPage ? <details className="mt-1 min-w-0">
      <summary className="w-fit cursor-pointer text-xs text-muted-foreground">{tx('resources:mcp.manual')}</summary>
      <div className="pt-2">{manual}</div>
    </details> : manual}
    {!serverPage && names.map(override)}
    {serverPage && mode === 'all' && names.length > 0 && <div className="max-h-64 overflow-y-auto divide-y divide-border">
      {names.map(override)}
    </div>}
  </fieldset>;
}
