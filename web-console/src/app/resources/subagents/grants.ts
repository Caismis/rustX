import { setExposure, toggleSource } from '../shared/sourcePolicy';
import type { NamedAgentProfileDocument as Profile, SourcePolicyDocument as Policy, SourceScope } from '../../../../../protocol/app-server/v103';

export const groups = ['native', 'mcp', 'skills', 'hooks', 'plugins'] as const;
export type Rule = Policy['exposure'] | boolean;
export function allowed(rule?: Rule) {
  return !!rule && rule !== 'disabled';
}
export type Group = typeof groups[number];
export type Item = {
  id: string;
  label?: string;
  owner?: SourceScope;
  root: boolean;
  policy?: Policy;
  exposure?: Policy['exposure'];
  parts?: { kind: 'skills' | 'mcp' | 'hooks'; name: string; sourceId?: string; policy?: Policy; root?: boolean; individual?: boolean }[];
  missing?: boolean;
  defaultSkill?: boolean;
};
export type Rules = NonNullable<Profile['exceptions']>;

export function setKey<T>(values: Record<string,T> | null | undefined, id: string, value?: T) {
  const next = new Map(Object.entries(values ?? {}));
  if (value === undefined) next.delete(id);
  else next.set(id, value);
  return Object.fromEntries(next);
}

export function on(exposure?: Policy['exposure']) {
  return !!exposure && exposure !== 'disabled';
}

export function selected(profile: Profile, group: Group, item: Item) {
  if (group === 'native') return on(profile.tools?.native?.[item.id]);
  if (group === 'mcp') return on(profile.tools?.sources?.[item.id]?.exposure);
  if (group === 'plugins' && item.parts?.some(part => part.individual)) return true;
  const ids = profile[group];
  return ids === 'all' ? !!item.defaultSkill : !!ids?.includes(item.id);
}

export function configured(profile: Profile, group: Group, options: Item[]) {
  if (profile.inherit?.[group]) {
    const ids = Object.keys(profile.exceptions?.[group] ?? {});
    return group === 'mcp' ? [...new Set([...ids, ...Object.keys(profile.exceptions?.mcp_tools ?? {})])] : ids;
  }
  if (group === 'mcp') return Object.keys(profile.tools?.sources ?? {}).filter(id => !id.startsWith('python:') && !id.startsWith('plugin:'));
  if (group === 'plugins') {
    const known = new Set(options.flatMap(item => item.parts?.map(part => part.sourceId) ?? []));
    const missing = Object.keys(profile.tools?.sources ?? {}).filter(id => id.startsWith('plugin:') && !known.has(id));
    return [...profile.plugins ?? [], ...missing];
  }
  if (group === 'native') return Object.keys(profile.tools?.native ?? {});
  const ids = profile[group];
  return ids === 'all' ? [] : ids ?? [];
}

export function toolSelected(policy: Policy | undefined, name: string) {
  return !!policy && (policy.selection === 'all' || policy.selection.includes(name)) && policy.tool_exposure?.[name] !== 'disabled';
}

export function clearPluginParts(profile: Profile, items: Item[]): Partial<Profile> {
  const parts = items.flatMap(item => item.parts ?? []);
  const servers = new Set(parts.map(part => part.sourceId).filter(Boolean));
  const skills = new Set(parts.filter(part => part.kind === 'skills').map(part => part.name));
  const patch: Partial<Profile> = {};
  const hooks = new Set(parts.filter(part => part.kind === 'hooks').map(part => part.name));
  if (profile.hooks?.some(id => hooks.has(id))) patch.hooks = profile.hooks.filter(id => !hooks.has(id));
  if (Array.isArray(profile.skills) && profile.skills.some(name => skills.has(name))) {
    patch.skills = profile.skills.filter(name => !skills.has(name));
  }
  const sources = profile.tools?.sources;
  if (sources && Object.keys(sources).some(id => servers.has(id))) {
    patch.tools = { ...profile.tools, sources: Object.fromEntries(Object.entries(sources).filter(([id]) => !servers.has(id))) };
  }
  return patch;
}

export function toggleInheritance(profile: Profile, group: Group, items: Item[], inherit: boolean, defaultSkills: string[] = []): Partial<Profile> {
  const exceptions = { ...profile.exceptions };
  const rules = exceptions[group];
  const tools = { ...profile.tools };
  const changes: Partial<Profile> = { inherit: { ...profile.inherit, [group]: inherit } };
  const enabled = (item: Item) => rules && Object.hasOwn(rules, item.id) ? allowed(rules[item.id]) : item.root;
  if (group === 'native') {
    changes.paused_code_native = undefined;
    if (inherit) delete tools.native;
    else tools.native = Object.fromEntries(items.filter(enabled).map(item => [item.id, exceptions.native?.[item.id] ?? item.exposure ?? 'direct']));
    changes.tools = tools;
  } else if (group === 'mcp') {
    const sources = new Map(Object.entries(tools.sources ?? {}).filter(([id]) => id.startsWith('python:') || id.startsWith('plugin:')));
    if (!inherit) for (const item of items) {
      const overrides = exceptions.mcp_tools?.[item.id];
      const include = Object.keys(overrides ?? {}).filter(name => allowed(overrides?.[name]));
      const [first, ...rest] = include;
      if (!enabled(item) && !item.policy && !first && !item.missing) continue;
      const explicitlyOff = rules?.[item.id] === 'disabled';
      const fromTool = !enabled(item) && first && !explicitlyOff;
      const base: Policy = item.policy ?? { selection: 'all', exposure: item.root ? 'direct' : 'disabled' };
      let policy: Policy = fromTool ? { selection: [first, ...rest], exposure: 'direct' }
        : setExposure(base, exceptions.mcp?.[item.id] ?? base.exposure);
      const exact = policy.selection === 'all' ? undefined : new Set(policy.selection);
      if (!explicitlyOff) for (const [name, allow] of Object.entries(overrides ?? {})) {
        if (allowed(allow)) exact?.add(name);
        else exact?.delete(name);
        const exposure = exact && !allowed(allow) || allow === policy.exposure ? undefined : allow;
        if (exposure || policy.tool_exposure) policy.tool_exposure = setKey(policy.tool_exposure, name, exposure);
      }
      if (exact) {
        const [head, ...tail] = exact;
        if (head) policy.selection = [head, ...tail];
        else if (policy.resources && policy.selection !== 'all') {
          policy.tool_exposure = Object.fromEntries(policy.selection.map(name => [name, 'disabled' as const]));
        } else policy = toggleSource(policy, false);
      }
      sources.set(item.id, policy);
    }
    tools.sources = Object.fromEntries(sources);
    changes.tools = tools;
    delete exceptions.mcp_tools;
  } else if (group === 'plugins') {
    Object.assign(changes, clearPluginParts(profile, items));
    changes.plugins = inherit ? undefined : [];
    changes.code_mode_plugins = inherit ? undefined : [];
    if (!inherit) for (const item of items) {
      if (!enabled(item) || item.id.startsWith('plugin:')) continue;
      const parts = item.parts ?? [];
      if (allowed(rules?.[item.id]) || parts.every(part => part.root)) {
        changes.plugins?.push(item.id);
        if ((rules?.[item.id] ?? item.exposure) === 'code_mode') changes.code_mode_plugins?.push(item.id);
        continue;
      }
      // A whole binding would grant parts that Root did not select.
      for (const part of parts.filter(part => part.root)) {
        if (part.kind === 'hooks') {
          changes.hooks = [...changes.hooks ?? profile.hooks ?? [], part.name];
        } else if (part.kind === 'skills') {
          const skills = changes.skills ?? profile.skills;
          changes.skills = [...skills === 'all' ? defaultSkills : skills ?? [], part.name];
        } else if (part.sourceId && part.policy) {
          const current = changes.tools ?? tools;
          changes.tools = { ...current, sources: setKey(current.sources, part.sourceId, part.policy) };
        }
      }
    }
  } else {
    changes[group] = inherit ? undefined : items.filter(enabled).map(item => item.id);
  }
  delete exceptions[group];
  if (profile.exceptions) changes.exceptions = exceptions;
  return changes;
}

type Origin = { name: string; owner: SourceScope; path: string };

export function rebindDraft<T extends Profile>(draft: T, previous: Map<string, string>, entries: readonly Origin[]): T {
  const changed = entries.filter(entry => previous.has(entry.name) && previous.get(entry.name) !== sourceIdentity(entry));
  if (!changed.length) return draft;
  const next = { ...draft };
  for (const { name } of changed) {
    if (next.tools?.sources && Object.hasOwn(next.tools.sources, name)) {
      next.tools = { ...next.tools, sources: setKey(next.tools.sources, name) };
    }
    const rules = next.exceptions;
    if (rules && (Object.hasOwn(rules.mcp ?? {}, name) || Object.hasOwn(rules.mcp_tools ?? {}, name))) {
      next.exceptions = { ...rules, mcp: setKey<Policy['exposure']>(rules.mcp, name, 'disabled'), mcp_tools: setKey(rules.mcp_tools, name) };
    }
  }
  return next;
}

export function sourceIdentity(entry: Origin) {
  return JSON.stringify([entry.owner, entry.path]);
}
