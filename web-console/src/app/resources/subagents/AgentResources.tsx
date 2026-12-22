import { useState } from 'react';
import { BookOpenIcon, ChevronRightIcon, PackageIcon, PlusIcon, TerminalIcon, WaypointsIcon, WebhookIcon, XIcon } from 'lucide-react';
import type { NamedAgentProfileDocument as Profile, SourceScope, SourceSettings } from '../../../../../protocol/app-server/v103';
import type { AppServerClient } from '../../../client/app-server';
import { useTranslation } from '../../../locale/react';
import { Button } from '@/components/ui/button';
import { Collapsible, CollapsiblePanel, CollapsibleTrigger } from '@/components/ui/collapsible';
import { Input } from '@/components/ui/input';
import { Switch } from '@/components/ui/switch';
import { Modal } from '../../../presentation/primitives/Modal';
import { matches, type Mode, nativeMatches } from '../../settings/tools/ToolFields';
import { Choice } from '../../settings/primitives/aria';
import { ChildToolActions } from '../../settings/tools/ChildToolFields';
import type { McpCatalog } from '../../tool-catalog';
import { SourcePolicyFields } from '../shared/SourcePolicyFields';
import { standaloneEntries } from '../shared/inventory';
import { useSkillCatalog } from '../skills/useSkillCatalog';
import { allowed, type Rule, clearPluginParts, configured, groups, on, selected, setKey, toggleInheritance, type Group, type Item, type Rules } from './grants';
import { Exposure, RouteChoice, RuleChoice, Server } from './GrantServer';

export interface Props {
  source: SourceSettings;
  scope: SourceScope;
  value: Profile;
  change: (patch: Partial<Profile>) => void;
  client?: AppServerClient;
  active: boolean;
  executionSession?: string;
  mcpCatalog?: McpCatalog;
  listingAuthority?: string;
  openPermissions?: (name: string, owner: SourceScope) => void;
  disabled: boolean;
  savedProfile?: string;
  initialDraft?: Profile;
  agent?: string;
}

const icons = { native: TerminalIcon, skills: BookOpenIcon, hooks: WebhookIcon, mcp: WaypointsIcon, plugins: PackageIcon };
const row = 'flex min-w-0 items-center gap-2 py-2 min-h-11 wrap-anywhere';
const hint = 'text-xs text-muted-foreground';
const identity = 'flex-1 justify-start h-auto min-w-0 whitespace-normal text-left gap-2 px-1 wrap-anywhere';

export function AgentResources(props: Props) {
  const { source, scope, client, active, executionSession, value, change, savedProfile } = props;
  const tx = useTranslation();
  const skills = useSkillCatalog(client, source, active, scope, 0, executionSession);
  const inventory = source.agent_resources;
  const resources = source.prospective_resources;
  const nativeLabels: Record<string, string> = {
    read: tx('resources:subagents.grants.native.read'),
    write: tx('resources:subagents.grants.native.write'),
    edit: tx('resources:subagents.grants.native.edit'),
    grep: tx('resources:subagents.grants.native.grep'),
    find: tx('resources:subagents.grants.native.find'),
    ls: tx('resources:subagents.grants.native.ls'),
    bash: tx('resources:subagents.grants.native.bash'),
    ask_user_question: tx('resources:subagents.grants.native.ask_user_question'),
    present: tx('resources:subagents.grants.native.present'),
    todo: tx('resources:subagents.grants.native.todo'),
  };
  const main = resources?.main?.tool_selection;
  const allowed = (workspace: boolean) => !workspace || scope === 'workspace';
  const hooks = (inventory?.hooks ?? []).filter(hook => allowed(hook.workspace));
  const hookLabel = (id: string) => id.slice(id.indexOf(':') + 1);
  const options: Record<Group, Item[]> = {
    native: nativeMatches('', tx, false).map(id => ({ id, label: nativeLabels[id], exposure: main?.native?.[id], root: !!main?.native?.[id] && main.native[id] !== 'disabled' })),
    mcp: standaloneEntries(source, scope, 'mcp', scope === 'user' ? 'owned' : 'all')
      .filter(entry => entry.valid !== false).map(({ name: id, owner, selected }) => ({ id, owner, root: !!selected, policy: main?.sources?.[id] })),
    skills: (skills?.skills ?? []).filter(skill => !skill.disable_model_invocation && !skill.provenance.plugin && allowed(skill.provenance.source === 'workspace'))
      .map(({ catalog: { name: id }, enabled_by_default }) => ({ id, defaultSkill: enabled_by_default, root: !!inventory?.skills.includes(id) })),
    hooks: hooks.map(({ id, enabled }) => ({
      id, label: hooks.some(other => id !== other.id && hookLabel(id) === hookLabel(other.id)) ? id : hookLabel(id), root: enabled,
    })),
    plugins: (inventory?.plugins ?? []).filter(plugin => allowed(plugin.workspace)).map<Item>(plugin => ({
      id: plugin.binding, root: plugin.enabled, exposure: !plugin.enabled ? 'disabled' : plugin.code_mode ? 'code_mode' : 'direct',
      parts: (['mcp', 'skills', 'hooks'] as const).flatMap(kind => plugin[kind].map(name => {
        const sourceId = kind === 'mcp' ? resources?.definitions.find(entry =>
          entry.family === 'mcp' && entry.plugin?.binding === plugin.binding && entry.name === `plugin:${entry.plugin.reference.name}:${name}`)?.name : undefined;
        const individual = kind === 'hooks' ? !!value.hooks?.includes(name) : kind === 'skills' ? Array.isArray(value.skills) && value.skills.includes(name)
          : !!sourceId && on(value.tools?.sources?.[sourceId]?.exposure);
        const root = kind === 'hooks' ? plugin.enabled : kind === 'skills' ? resources?.main?.skills.some(skill => skill.name === name)
          : !!sourceId && on(main?.sources?.[sourceId]?.exposure);
        return { kind, name, sourceId, policy: sourceId ? main?.sources?.[sourceId] : undefined, root, individual };
      })),
    })).filter(plugin => plugin.parts?.length),
  };
  return <div className="flex min-w-0 flex-col gap-8">
    <Choice<Mode | 'inherit'> label={tx('resources:subagents.editor.tool-mode')}
      disabled={props.disabled} value={value.tools?.mode ?? 'inherit'}
      options={[
        ['inherit', tx('resources:subagents.grants.inherit')],
        ['direct', tx('settings:tools-page.direct')],
        ['hybrid', tx('settings:tools-page.hybrid')],
        ['code_only', tx('settings:tools-page.code_only')],
      ]}
      onChange={mode => change({ tools: { ...value.tools, mode: mode === 'inherit' ? undefined : mode } })} />
    {groups.map(group => {
      const needsSkills = group === 'skills' || (group === 'plugins' && value.skills === 'all' && value.inherit?.plugins);
      const status = needsSkills && skills?.error !== undefined ? tx('resources:subagents.skills-failed')
        : needsSkills && active && client && (!skills || skills.pending) ? tx('resources:subagents.discovering-skills')
        : ((group === 'plugins' || group === 'hooks') && !inventory) || (needsSkills && !skills)
          ? tx('resources:subagents.grants.unavailable') : undefined;
      return <ResourceGroup key={group} panel={props} group={group} options={options[group]} status={status} skills={options.skills} />;
    })}
    {Object.entries(value.tools?.sources ?? {}).filter(([id]) => id.startsWith('python:')).map(([id, policy]) =>
      <section key={id} aria-label={id} className="grid gap-2">
        <div className={row}>
          <h2 className="m-0 flex-1 text-sm font-semibold">{tx('settings:extensions.managed-python')} · {id.slice(7)}</h2>
          <Button type="button" size="sm" variant="ghost" disabled={props.disabled}
            aria-label={tx('resources:subagents.grants.remove', { p0: id })}
            onClick={() => change({ tools: { ...value.tools, sources: setKey(value.tools?.sources, id) } })}><XIcon /></Button>
        </div>
        <SourcePolicyFields name={id} agent={props.agent ?? tx('resources:subagents.new')} disabled={props.disabled}
          value={policy} change={next => change({ tools: { ...value.tools, sources: setKey(value.tools?.sources, id, next) } })} />
      </section>)}
    {!value.inherit?.native && !value.inherit?.mcp && <Collapsible>
      <CollapsibleTrigger render={<Button type="button" size="sm" variant="ghost" />}>{tx('resources:subagents.grants.advanced')}</CollapsibleTrigger>
      <CollapsiblePanel>
        <div className="grid gap-3 pt-2">
          <ChildToolActions profile={savedProfile} resources={resources && {
            main, agents: Object.fromEntries(Object.entries(resources.agents).map(([name, agent]) => [name, agent.tool_selection])),
          }} value={{ mode: value.tools?.mode ?? undefined, native: value.tools?.native ?? {}, sources: value.tools?.sources ?? {} }}
            change={tools => change({ tools })} />
        </div>
      </CollapsiblePanel>
    </Collapsible>}
  </div>;
}

function ResourceGroup({ panel, group, options, status, skills }: { skills: Item[]; panel: Props; group: Group; options: Item[]; status?: string }) {
  const { value, change, disabled } = panel;
  const tx = useTranslation();
  const title = tx(`resources:subagents.grants.${group}`);
  const inherit = !!value.inherit?.[group];
  const directOnly = (value.tools?.mode ?? panel.source.prospective_resources?.main?.tool_selection.mode) === 'direct';
  const conflict = directOnly && itemsWithCode();
  function itemsWithCode() {
    if (group === 'skills' || group === 'hooks') return false;
    return options.some(item => {
      const id = item.id;
      const mode = inherit ? value.exceptions?.[group]?.[id] ?? item.exposure ?? item.policy?.exposure
        : group === 'native' ? value.tools?.native?.[id] : group === 'plugins'
          ? value.plugins?.includes(id) && value.code_mode_plugins?.includes(id) ? 'code_mode' : undefined
          : value.tools?.sources?.[id]?.exposure;
      return mode === 'code_mode' || group === 'mcp' && mode !== 'disabled' &&
        Object.values(inherit ? { ...item.policy?.tool_exposure, ...value.exceptions?.mcp_tools?.[id] }
          : value.tools?.sources?.[id]?.tool_exposure ?? {}).includes('code_mode');
    });
  }
  const [draft, setDraft] = useState<Rules>();
  const [query, setQuery] = useState('');
  const edit = (name = '') => { setDraft(value.exceptions ?? {}); setQuery(name); };
  const Icon = icons[group];
  const bundled = group === 'skills' || group === 'hooks' ? new Set(panel.source.agent_resources?.plugins.flatMap(plugin => plugin[group])) : undefined;
  const [detached, setDetached] = useState<Profile>();
  const original = detached ?? (panel.savedProfile
    ? panel.source.agents.find(agent => agent.name === panel.savedProfile && agent.scope === panel.scope)?.source.authored
    : panel.initialDraft);
  const ids = new Set(configured(value, group, options));
  const saved = !inherit && original && !original.inherit?.[group] ? configured(original, group, options) : [];
  const available = new Map(options.map(item => [item.id, item]));
  const missing = [...new Set([...saved, ...ids])].filter(id => !available.has(id) && !bundled?.has(id)).map(id => ({ id, root: false, missing: true }));
  const items: Item[] = [...options, ...missing];
  const exceptions = value.exceptions ?? {};
  const count = inherit ? Object.keys(exceptions[group] ?? {}).length + (group === 'mcp'
    ? Object.values(exceptions.mcp_tools ?? {}).reduce((sum, tools) => sum + Object.keys(tools).length, 0) : 0)
    : items.filter(item => item.missing ? ids.has(item.id) : selected(value, group, item)).length;
  const update = (id: string, checked: boolean) => {
    const tools = value.tools;
    if (group === 'native') {
      const paused = new Set(value.paused_code_native);
      const restore = paused.has(id) ? 'code_mode' : 'direct';
      if (!checked && tools?.native?.[id] === 'code_mode') paused.add(id);
      else paused.delete(id);
      change({ paused_code_native: paused.size ? [...paused] : undefined,
        tools: { ...tools, native: setKey(tools?.native, id, checked ? restore : undefined) } });
    } else if (group === 'mcp' || (group === 'plugins' && id.startsWith('plugin:'))) change({ tools: { ...tools, sources: setKey(tools?.sources, id, checked ? original?.tools?.sources?.[id] : undefined) } });
    else {
      const current = value[group];
      const chosen = new Set(current === 'all' ? items.filter(item => item.defaultSkill).map(item => item.id) : current);
      if (checked) chosen.add(id);
      else chosen.delete(id);
      const ordered = new Set([...saved.filter(name => chosen.has(name)), ...chosen]);
      const cleared = group === 'plugins' ? clearPluginParts(value, items.filter(item => item.id === id)) : {};
      if (group === 'plugins' && !checked && !available.has(id)) {
        cleared.code_mode_plugins = value.code_mode_plugins?.filter(key => key !== id);
      }
      change({ ...cleared, [group]: [...ordered] });
    }
  };
  const rule = (item: Item, name?: string) => {
    const id = item.id;
    const label = name ? `${id} · ${name}` : item.label ?? id;
    const enabled = name ? exceptions.mcp_tools?.[id]?.[name] : exceptions[group]?.[id];
    const remove = () => {
      if (!name) return change({ exceptions: { ...exceptions, [group]: setKey<Rule>(exceptions[group], id) } });
      const tools = setKey(exceptions.mcp_tools?.[id], name);
      change({ exceptions: { ...exceptions, mcp_tools: setKey(exceptions.mcp_tools, id, Object.keys(tools).length ? tools : undefined) } });
    };
    return <div className={row} key={JSON.stringify([id, name])}>
      <Button variant="ghost" type="button" className={identity} disabled={item.missing || disabled} onClick={() => edit(id)}>
        <Icon aria-hidden="true" />{label}
        {item.parts && <PartsSummary item={item} />}
        {!item.missing && <span className={allowed(enabled) ? 'ml-auto text-link' : 'ml-auto text-muted-foreground'}>{tx(enabled === 'code_mode' ? 'resources:source-policy.only-code' : allowed(enabled) ? 'resources:subagents.grants.on' : 'resources:subagents.grants.off')}</span>}
      </Button>
      {item.missing && <span className="text-xs text-warning-foreground">{tx('resources:subagents.grants.missing')}</span>}
      <Button type="button" variant="ghost" size="icon-sm" disabled={disabled} onClick={remove}
        aria-label={tx(item.missing ? 'resources:subagents.grants.remove' : 'resources:subagents.grants.restore', { p0: label })}><XIcon /></Button>
    </div>;
  };
  const renderItem = (item: Item, editing?: Rules) => {
    const { id, parts } = item;
    const label = item.label ?? id;
    if (item.missing) {
      const retained = ids.has(id);
      return <div key={id} className={row}>
        <Icon className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
        <span className="grid flex-1 gap-1">{label}
          <span className="text-xs text-warning-foreground" role="status">
            {tx(retained ? 'resources:subagents.grants.missing' : 'resources:subagents.grants.pending')}
          </span>
        </span>
        <Switch aria-label={label} checked={retained} disabled={disabled} onCheckedChange={next => update(id, next)} />
      </div>;
    }
    if (group === 'mcp') return <Server key={JSON.stringify([id, panel.listingAuthority])} item={item} panel={panel} rules={editing} setRules={setDraft} query={query} />;
    if (editing && !matches(query, id, label, ...parts?.map(part => part.name) ?? [])) return null;
    const checked = editing ? allowed(editing[group]?.[id] ?? item.root) : selected(value, group, item);
    const editRule = (next?: Rule) => {
      if (editing) setDraft({ ...editing, [group]: setKey<Rule>(editing[group], id, next) });
    };
    const control = editing ? group === 'native' || group === 'plugins'
      ? <RouteChoice label={label} root={item.exposure ?? (item.root ? 'direct' : 'disabled')} value={editing[group]?.[id]} change={editRule} />
      : <RuleChoice label={label} root={item.root} value={editing[group]?.[id]} change={editRule} />
      : <Switch aria-label={label} checked={checked} disabled={disabled} onCheckedChange={next => update(id, next)} />;
    const partial = !editing && !value.plugins?.includes(id) && parts?.some(part => part.individual);
    if (parts) return <Collapsible key={id} defaultOpen={editing && query === id}>
      <div className={row}>
        <CollapsibleTrigger render={<Button type="button" variant="ghost" className={identity} />}>
          <PackageIcon /><span className="grid min-w-0 gap-1">{label}<PartsSummary item={item} />
            {partial && <span className={hint}>{tx('resources:subagents.grants.individual')}</span>}
          </span><ChevronRightIcon className="ml-auto in-aria-expanded:rotate-90" />
        </CollapsibleTrigger>
        {!editing && value.plugins?.includes(id) && parts.some(part => part.kind === 'mcp') &&
          <Choice disabled={disabled} hideLabel label={tx('settings:tools-page.exposure', { name: id })}
            value={value.code_mode_plugins?.includes(id) ? 'code_mode' : 'direct'}
            options={[[ 'direct', tx('resources:subagents.grants.on') ], ['code_mode', tx('resources:source-policy.only-code')]]}
            onChange={mode => change({ code_mode_plugins: [...(value.code_mode_plugins ?? []).filter(key => key !== id), ...mode === 'code_mode' ? [id] : []] })} />}
        {control}
      </div>
      <CollapsiblePanel>
        <div className="rounded-lg bg-muted px-3 divide-y divide-border">
          {parts.map(({ kind, name, individual, root }) => <div key={JSON.stringify([kind, name])} className={row}>
            <span className={hint}>{kind === 'mcp' ? 'MCP' : tx(`resources:subagents.grants.${kind}`)}</span>{kind === 'skills' ? name.slice(name.indexOf(':') + 1) : name}
            <span className="ml-auto text-xs text-muted-foreground">{tx((partial ? individual : editing && editing.plugins?.[id] === undefined ? root : checked) ? 'resources:subagents.grants.on' : 'resources:subagents.grants.off')}</span>
          </div>)}
        </div>
      </CollapsiblePanel>
    </Collapsible>;
    return <div key={id} className={row}>
      <Icon className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" /><span className="flex-1">{label}</span>
      {!editing && group === 'native' && checked && <Exposure disabled={disabled} name={id} value={value.tools?.native?.[id]} change={next =>
        change({ tools: { ...value.tools, native: setKey(value.tools?.native, id, next) } })} />}
      {control}
    </div>;
  };
  return <section aria-label={title} className="grid min-w-0 grid-cols-1 gap-2">
    <div className="flex flex-wrap items-center justify-between gap-2">
      <h2 className="m-0 text-base font-semibold">{title}{count > 0 && <span className="ml-2 text-xs font-normal text-muted-foreground">
        {tx(inherit ? 'resources:subagents.grants.count' : 'resources:subagents.grants.selected', { count })}</span>}</h2>
      <label className="flex items-center gap-2 text-xs text-muted-foreground">{tx('resources:subagents.grants.inherit')}
        <Switch aria-label={tx('resources:subagents.grants.toggle', { p0: title })} checked={inherit} disabled={disabled || !!status}
          onCheckedChange={next => {
            const patch = toggleInheritance(value, group, items, next, skills.filter(item => item.defaultSkill).map(item => item.id));
            if (bundled && (group === 'skills' || group === 'hooks')) {
              const previous = value[group];
              const next = patch[group];
              const retained = Array.isArray(previous) ? previous.filter(name => bundled.has(name)) : [];
              if (retained.length) patch[group] = [...retained, ...Array.isArray(next) ? next : []];
            }
            setDetached(next ? undefined : { ...value, ...patch });
            change(patch);
          }} />
      </label>
    </div>
    {conflict && <span role="status" className="text-xs text-warning-foreground">{tx('resources:source-policy.no-code')}</span>}
    {group === 'plugins' && !inherit && !status && options.length > 0 && <span className={hint}>{tx('resources:subagents.grants.plugin-note')}</span>}
    {status ? <span role="status" className={hint}>{status}</span> : <>
      <div className="min-w-0 divide-y divide-border">
        {inherit ? items.flatMap(item => [
          ...(Object.hasOwn(exceptions[group] ?? {}, item.id) ? [rule(item)] : []),
          ...group === 'mcp' ? Object.keys(exceptions.mcp_tools?.[item.id] ?? {}).map(tool => rule(item, tool)) : [],
        ]) : items.map(item => renderItem(item))}
        {!inherit && !items.length && <span className={hint}>{tx('resources:subagents.grants.empty')}</span>}
      </div>
      {inherit && <Button variant="outline" type="button" className="w-full border-dashed" disabled={disabled}
        aria-label={tx('resources:subagents.grants.add-label', { p0: title })} onClick={() => edit()}><PlusIcon />{tx('resources:subagents.grants.add')}</Button>}
    </>}
    {draft && <Modal open title={tx('resources:subagents.grants.title', { p0: title })} closeLabel={tx('resources:subagents.grants.close')}
      description={group === 'plugins' ? tx('resources:subagents.grants.plugin-note') : undefined}
      className="w-[min(32rem,100%)]!" onClose={() => setDraft(undefined)} footer={<>
        <Button type="button" variant="outline" onClick={() => setDraft(undefined)}>{tx('resources:subagents.grants.cancel')}</Button>
        <Button type="button" disabled={disabled} onClick={() => { change({ exceptions: draft }); setDraft(undefined); }}>{tx('resources:subagents.grants.done')}</Button>
      </>}>
      <Input data-modal-autofocus type="search" aria-label={tx('resources:subagents.grants.search')} placeholder={tx('resources:subagents.grants.search')}
        value={query} onChange={event => setQuery(event.target.value)} />
      <div className="mt-3 min-w-0 divide-y divide-border">
        {options.map(item => renderItem(item, draft))}
        <p className="only:block hidden text-xs text-muted-foreground">{tx('resources:subagents.grants.empty')}</p>
      </div>
    </Modal>}
  </section>;
}

function PartsSummary({ item }: { item: Item }) {
  const tx = useTranslation();
  return <span className="flex flex-wrap gap-x-2 text-xs text-muted-foreground">{(['mcp', 'skills', 'hooks'] as const).flatMap(kind => {
    const count = item.parts?.filter(part => part.kind === kind).length;
    return count ? [<span key={kind} className="whitespace-nowrap">{count} {kind === 'mcp' ? 'MCP' : tx(`resources:subagents.grants.${kind}`)}</span>] : [];
  })}</span>;
}
