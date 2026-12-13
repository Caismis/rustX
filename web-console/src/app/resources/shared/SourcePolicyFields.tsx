import { useContext, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { ChevronDownIcon } from 'lucide-react';
import type { McpIcon, SourceExposure, SourcePolicyDocument, WorkflowToolSource } from '../../../../../protocol/app-server/v91';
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
export function SourcePolicyFields({ name, agent, value: authored, change, disabled, tools, catalog, toolDetails }: {
  name: string; agent: string; value?: SourcePolicyDocument; change: (policy: SourcePolicyDocument) => void;
  disabled?: boolean; tools?: readonly ToolOption[]; catalog?: SourceCatalogRead;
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
  return <div className="grid gap-2 min-w-0">
    <Choice label={tx('resources:source-policy.exposure', { p0: agent, p1: name })} value={value.exposure}
      disabled={disabled} options={[
        ['direct', tx('resources:source-policy.direct')],
        ['code_mode', tx('resources:source-policy.code_mode')],
        ['disabled', tx('resources:source-policy.disabled')],
      ]} onChange={exposure => change({ ...value, exposure })} />
    <Collapsible onOpenChange={open => { if (!open) request.current?.abort(); }}>
      <CollapsibleTrigger render={<Button variant="ghost" size="coss-sm" />} type="button"
        aria-label={tx('resources:source-policy.tools-for', { p0: name })}>
        {tx('resources:source-policy.tool-scope')} · {scope}<ChevronDownIcon aria-hidden="true" />
      </CollapsibleTrigger>
      <CollapsiblePanel>
        <div className="grid gap-2 pt-2">
          {catalog && <div className="flex items-center gap-2 flex-wrap">
            {listed && <CatalogIcon icons={listed.server?.icons} />}
            {listing.status !== 'idle' && <span role="status" className="text-xs text-muted-foreground">
              {tx(listing.status === 'loading' ? 'resources:subagents.loading-mcp-tools'
                : failed ? 'resources:subagents.mcp-tools-failed'
                  : listed?.tools.length ? 'resources:source-policy.catalog-listed' : 'resources:subagents.mcp-empty')}
            </span>}
            <Button type="button" size="coss-sm" variant="outline" disabled={listing.status === 'loading'} onClick={() => list(listing.status !== 'idle')}>
              {tx(failed ? 'resources:subagents.retry-mcp-tools' : listing.status === 'idle' ? 'resources:plugins.load-tools' : 'resources:refresh')}
            </Button>
          </div>}
          <PolicySelection key={reset} name={name} value={value} change={change} disabled={disabled} tools={listedTools} />
          {toolDetails?.(listedTools ?? [])}
        </div>
      </CollapsiblePanel>
    </Collapsible>
    {authored?.exposure === 'disabled' && <p className="m-0 text-xs text-muted-foreground">{tx('resources:source-policy.retained')}</p>}
  </div>;
}

function PolicySelection({ name, value, change, disabled, tools }: {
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
    const next = { ...value, selection };
    if (overrides.size) next.tool_exposure = Object.fromEntries(overrides);
    else delete next.tool_exposure;
    change(next);
  };
  const setExact = ([first, ...rest]: string[]) => {
    if (first) {
      const selected = new Set([first, ...rest]);
      for (const key of overrides.keys()) if (!selected.has(key)) overrides.delete(key);
      saveOverrides([first, ...rest]);
    }
    else if (value.exposure !== 'disabled') change({ ...value, exposure: 'disabled' });
  };
  const mode = choosingExact || Array.isArray(value.selection) ? 'exact' : 'all';
  const [extra, setExtra] = useState<string[]>([]);
  const names = mode === 'all' ? [...new Set([...options.keys(), ...extra])] : exact;
  const canAdd = !disabled && rawName.length > 0 && !names.includes(rawName);
  const add = () => {
    if (!canAdd) return;
    if (mode === 'all') setExtra([...extra, rawName]);
    else setExact([...exact, rawName]);
    setRawName('');
  };
  return <fieldset className="m-0 grid min-w-0 gap-2 border-0 p-0" disabled={disabled}>
    <legend className="sr-only">{tx('resources:source-policy.tools-for', { p0: name })}</legend>
    <Choice label={tx('settings:controls.selection')} value={mode} disabled={disabled}
      options={[
        ['all', tx('resources:source-policy.all')],
        ['exact', tx('resources:mcp.selected-tools')],
      ]} onChange={next => {
        setChoosingExact(next === 'exact');
        if (next === 'all' && value.selection !== 'all') change({ ...value, selection: 'all' });
      }} />
    {mode === 'all' ? <p className="m-0 text-xs text-muted-foreground">{tx('resources:mcp.all-tools')}</p> : <>
      {value.selection === 'all' && <p className="m-0 text-xs text-muted-foreground">{tx('resources:source-policy.exact-draft')}</p>}
      {!!options.size && <ResourceChoices compactTools label={tx('resources:subagents.mcp-tool-list', { p0: name })}
        options={[...options.values()]} selected={exact} change={setExact} />}
    </>}
    {!name.startsWith('python:') && <p className="m-0 text-xs text-muted-foreground">{tx('settings:tools-page.resources-help')}</p>}
    <div className="flex flex-wrap gap-2 items-end">
        <label className="grid gap-1 text-xs font-medium min-w-0">{tx('resources:plugins.raw-tool')}
          <Input size="sm" autoCapitalize="none" spellCheck={false} autoCorrect="off" value={rawName} onChange={event => setRawName(event.target.value)} onKeyDown={event => {
            if (event.key === 'Enter') { event.preventDefault(); add(); }
          }} />
        </label>
      <Button type="button" size="coss-sm" variant="outline" disabled={!canAdd} onClick={add}>
        {tx(mode === 'all' ? 'settings:tools-page.override' : 'resources:plugins.select-tool')}
      </Button>
    </div>
    {names.map(tool => <Choice<SourceExposure | ''> key={tool} label={tx('settings:tools-page.exposure', { name: tool })}
      disabled={disabled} value={overrides.get(tool) ?? ''} options={[
        ['', tx('settings:tools-page.follow', { value: tx(`resources:source-policy.${value.exposure}`) })],
        ['direct', tx('resources:source-policy.direct')], ['code_mode', tx('resources:source-policy.code_mode')],
        ['disabled', tx('resources:source-policy.disabled')],
      ]} onChange={next => {
        if (next) overrides.set(tool, next);
        else overrides.delete(tool);
        saveOverrides(value.selection);
      }} />)}
  </fieldset>;
}
