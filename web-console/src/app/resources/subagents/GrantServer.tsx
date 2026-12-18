import { selectTools, setExposure, toggleSource } from '../shared/sourcePolicy';
import { useLayoutEffect, useRef, useState } from 'react';
import { ChevronRightIcon, WaypointsIcon, XIcon } from 'lucide-react';
import type { SourceExposure, SourcePolicyDocument } from '../../../../../protocol/app-server/v101';
import { Button } from '@/components/ui/button';
import { Collapsible, CollapsiblePanel, CollapsibleTrigger } from '@/components/ui/collapsible';
import { Input } from '@/components/ui/input';
import { Switch } from '@/components/ui/switch';
import { useTranslation } from '../../../locale/react';
import { Choice } from '../../settings/primitives/aria';
import { matches } from '../../settings/tools/ToolFields';
import { useCatalogRead, useMcpCatalog } from '../../tool-catalog';
import type { Props } from './AgentResources';
import { on, setKey, toolSelected, type Item, type Rules } from './grants';

export function RuleChoice({ label, root, value, change }: {
  label: string; root: boolean; value?: boolean; change: (next?: boolean) => void;
}) {
  const tx = useTranslation();
  return <Choice hideLabel label={label} value={value === undefined ? 'inherit' : value ? 'on' : 'off'}
    options={[
      ['inherit', tx('resources:subagents.grants.follow', { p0: tx(root ? 'resources:subagents.grants.on' : 'resources:subagents.grants.off') })],
      ['on', tx('resources:subagents.grants.always-on')],
      ['off', tx('resources:subagents.grants.always-off')],
    ]} onChange={next => change(next === 'inherit' ? undefined : next === 'on')} />;
}

export function RouteChoice({ label, root, value, change }: {
  label: string; root?: SourceExposure; value?: SourceExposure; change: (next?: SourceExposure) => void;
}) {
  const tx = useTranslation();
  return <Choice<SourceExposure | 'inherit'> hideLabel label={label} value={value ?? 'inherit'} options={[
    ['inherit', tx('resources:subagents.grants.follow', { p0: tx(`resources:source-policy.${root ?? 'disabled'}`) })],
    ['direct', tx('resources:subagents.grants.always-on')],
    ['code_mode', tx('resources:source-policy.only-code')],
    ['disabled', tx('resources:subagents.grants.always-off')],
  ]} onChange={next => change(next === 'inherit' ? undefined : next)} />;
}

export function Exposure({ name, value, change, disabled }: { disabled?: boolean; name: string; value?: SourceExposure; change: (next: SourceExposure) => void }) {
  const tx = useTranslation();
  return <Choice<SourceExposure> disabled={disabled} hideLabel label={tx('settings:tools-page.exposure', { name })} value={value ?? 'direct'}
    options={(['direct', 'code_mode', 'disabled'] as const).map(mode => [mode, tx(`resources:source-policy.${mode}`)] as const)} onChange={change} />;
}

const row = 'flex min-w-0 flex-wrap items-center gap-2 py-2 wrap-anywhere';
export function Server({ item, panel, rules, setRules, query }: {
  item: Item; panel: Props; rules?: Rules; setRules: (next: Rules) => void; query: string;
}) {
  const tx = useTranslation();
  const { id, owner } = item;
  const { value, scope, change, openPermissions, disabled } = panel;
  const catalog = useMcpCatalog(panel.mcpCatalog, scope, id, owner);
  const listing = useCatalogRead(catalog);
  const listed = listing.status === 'ready' && listing.value.state === 'listed' ? listing.value.tools : undefined;
  const request = useRef<AbortController | null>(null);
  useLayoutEffect(() => () => request.current?.abort(), [catalog]);
  const [choosingExact, setChoosingExact] = useState(false);
  const [raw, setRaw] = useState('');
  const [open, setOpen] = useState(false);
  const policy: SourcePolicyDocument = (rules ? item.policy : value.tools?.sources?.[id]) ?? { exposure: 'disabled', selection: 'all' };
  const save = (next: SourcePolicyDocument) => change({ tools: { ...value.tools, sources: setKey(value.tools?.sources, id, next) } });
  const exactDraft = !rules && choosingExact && policy.selection === 'all';
  const exact = policy.selection === 'all' ? [] : policy.selection;
  const toolRules = rules?.mcp_tools?.[id];
  // A resource-only Exact grant retains a disabled name to keep the selection nonempty.
  // Only the live catalog can bring that tool back as an unchecked option.
  const configured = policy.selection === 'all' ? Object.keys(policy.tool_exposure ?? {})
    : exact.filter(name => policy.tool_exposure?.[name] !== 'disabled' || policy.resume_code_tools?.includes(name));
  const names = new Set([...listed?.map(tool => tool.name) ?? [], ...configured, ...Object.keys(toolRules ?? {})]);
  const search = rules && !matches(query, id) ? query : '';
  const visible = [...names].filter(name => matches(search, name));
  if (search && !visible.length) return null;
  const override = (name: string, next?: SourceExposure) => {
    const tools = setKey(toolRules, name, next);
    setRules({ ...rules, mcp_tools: setKey(rules?.mcp_tools, id, Object.keys(tools).length ? tools : undefined) });
  };
  const toggle = (name: string, checked: boolean) => {
    if (rules) return override(name, checked ? 'direct' : 'disabled');
    const next = { ...policy };
    const paused = new Set(policy.resume_code_tools);
    const restore = checked && paused.has(name) ? 'code_mode' : undefined;
    if (!checked && (policy.tool_exposure?.[name] ?? policy.exposure) === 'code_mode') paused.add(name);
    else paused.delete(name);
    if (paused.size) next.resume_code_tools = [...paused];
    else delete next.resume_code_tools;
    if (policy.selection === 'all') {
      if (exactDraft) {
        const exposure = policy.tool_exposure?.[name];
        return save({ ...selectTools(policy, [name]), tool_exposure: exposure && on(exposure) ? { [name]: exposure } : {} });
      }
      next.tool_exposure = setKey(policy.tool_exposure, name, checked ? restore : 'disabled');
    } else {
      const remaining = new Set(exact);
      if (checked) remaining.add(name);
      else remaining.delete(name);
      const [first, ...rest] = remaining;
      if (!first) return save(policy.resources
        ? { ...next, tool_exposure: setKey(policy.tool_exposure, name, 'disabled') }
        : toggleSource(policy, false));
      next.selection = [first, ...rest];
      next.tool_exposure = setKey(policy.tool_exposure, name, restore);
    }
    save(next);
  };
  const removePolicy = () => {
    setChoosingExact(false);
    change({ tools: { ...value.tools, sources: setKey(value.tools?.sources, id) } });
  };
  const removeTool = (name: string) => {
    const tool_exposure = setKey(policy.tool_exposure, name);
    const resume_code_tools = policy.resume_code_tools?.filter(tool => tool !== name);
    if (policy.selection === 'all') return save({ ...policy, tool_exposure, resume_code_tools });
    const [first, ...others] = exact.filter(tool => tool !== name);
    if (!first) {
      if (!policy.resources) return removePolicy();
      return save({ ...policy, resume_code_tools, tool_exposure: setKey(tool_exposure, name, 'disabled') });
    }
    save({ ...policy, tool_exposure, resume_code_tools, selection: [first, ...others] });
  };
  const active = on(policy.exposure);
  const expanded = open || !!search || !!rules && query === id;
  return <Collapsible role="region" aria-label={id} open={expanded} onOpenChange={next => {
    setOpen(next);
    if (!next) request.current?.abort();
  }}>
    <div className={row}>
      <CollapsibleTrigger render={<Button variant="ghost" type="button" className="min-w-0 h-auto px-1 flex-1 justify-start text-left whitespace-normal wrap-anywhere" />}>
        <WaypointsIcon />{id}<ChevronRightIcon className="ml-auto in-aria-expanded:rotate-90" />
      </CollapsibleTrigger>
      {rules ? <RouteChoice label={id} root={policy.exposure} value={rules.mcp?.[id]} change={next => setRules({ ...rules, mcp: setKey(rules.mcp, id, next) })} />
        : <Switch aria-label={id} disabled={disabled} checked={active} onCheckedChange={checked => save(toggleSource(policy, checked))} />}
    </div>
    <CollapsiblePanel>
      <div className="grid gap-2 min-w-0 rounded-lg bg-muted p-3">
        {!rules && <div className={row}>
          <Exposure disabled={disabled} name={id} value={policy.exposure} change={exposure => save(setExposure(policy, exposure))} />
          <label className="flex items-center gap-2">{tx('resources:source-policy.resources')}
            <Switch disabled={disabled} checked={policy.resources ?? policy.selection === 'all'}
              onCheckedChange={resources => save({ ...policy, resources })} />
          </label>
          <Choice disabled={disabled} label={tx('settings:controls.selection')} value={exactDraft || exact.length ? 'exact' : 'all'}
            options={[['all', tx('resources:source-policy.all')], ['exact', tx('resources:mcp.selected-tools')]]}
            onChange={mode => {
              setChoosingExact(mode === 'exact' && !exact.length);
              if (mode === 'all') save(selectTools(policy, 'all'));
            }} />
          {exactDraft && <span className="text-xs text-muted-foreground">{tx('resources:source-policy.exact-draft')}</span>}
          {value.tools?.sources?.[id] && <Button type="button" size="sm" variant="outline" disabled={disabled} onClick={removePolicy}>{tx('resources:source-policy.remove')}</Button>}
          {openPermissions && owner && <Button type="button" size="sm" variant="outline" onClick={() => openPermissions(id, owner)}>{tx('resources:mcp.permissions')}</Button>}
          {!active && <span className="text-xs text-muted-foreground">{tx('resources:subagents.grants.paused')}</span>}
        </div>}
        {catalog && <div className={row}>
          <Button type="button" variant="outline" size="sm" disabled={listing.status === 'loading'} onClick={() => {
            request.current?.abort();
            request.current = new AbortController();
            void catalog.load(listing.status !== 'idle', request.current.signal);
          }}>{tx(listing.status === 'idle' ? 'resources:plugins.load-tools' : 'resources:refresh')}</Button>
          {listing.status !== 'idle' && !listed?.length && <span className="text-xs text-muted-foreground" role="status">
            {tx(listing.status === 'loading' ? 'resources:subagents.loading-mcp-tools' : listed ? 'resources:subagents.mcp-empty' : 'resources:subagents.mcp-tools-failed')}
          </span>}
        </div>}
        {visible.map(name => {
          const label = `${id} · ${name}`;
          const checked = !exactDraft && toolSelected(policy, name);
          const missing = listed && !listed.some(tool => tool.name === name);
          return <div key={name} className={row}>
            <span className="flex-1">{name}<span className="block text-xs text-muted-foreground">{listed?.find(tool => tool.name === name)?.description}</span></span>
            {missing && <span className="text-xs text-warning-foreground">{tx('resources:subagents.grants.missing')}</span>}
            {missing && !rules ? <Button type="button" disabled={disabled} variant="ghost" size="icon-sm"
              aria-label={tx('resources:subagents.grants.remove', { p0: label })} onClick={() => removeTool(name)}><XIcon /></Button>
              : rules ? <RouteChoice label={label} root={active && checked ? policy.tool_exposure?.[name] ?? policy.exposure : 'disabled'} value={toolRules?.[name]} change={next => override(name, next)} />
              : <>
                {checked && <Choice<SourceExposure | ''> disabled={disabled} hideLabel label={tx('settings:tools-page.exposure', { name })}
                  value={policy.tool_exposure?.[name] ?? ''} options={[
                    ['', tx('settings:tools-page.follow', { value: tx(`resources:source-policy.${policy.exposure}`) })],
                    ['direct', tx('resources:source-policy.direct')], ['code_mode', tx('resources:source-policy.code_mode')],
                  ]} onChange={next => save({ ...policy, tool_exposure: setKey(policy.tool_exposure, name, next || undefined) })} />}
                <Switch aria-label={label} checked={checked} disabled={disabled} onCheckedChange={next => toggle(name, next)} />
              </>}
          </div>;
        })}
        <div className={row}>
          <Input aria-label={tx('resources:subagents.grants.tool')} placeholder={tx('resources:subagents.grants.tool')} className="min-w-0 flex-1" value={raw} onChange={event => setRaw(event.target.value)} />
          <Button type="button" size="sm" variant="outline" disabled={!raw.trim() || disabled} onClick={() => {
            const name = raw.trim();
            if (!rules && policy.selection === 'all' && !exactDraft) save({ ...policy, tool_exposure: setKey(policy.tool_exposure, name, 'direct') });
            else toggle(name, true);
            setRaw('');
          }}>{tx('resources:subagents.grants.add-tool')}</Button>
        </div>
      </div>
    </CollapsiblePanel>
  </Collapsible>;
}
