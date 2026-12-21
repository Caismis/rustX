import type { SourceMutation, SourcePolicyDocument, SourceSettings, SourceTarget } from '../../../protocol/app-server/v102.ts';
import { inspect, transient, type CommandOutcome } from './outcome.ts';

export const sourcePolicyUsage =
  'source-policy (root <source> | agent <name> <source>) [direct|code_mode|disabled [all|exact <tool>... ] | tool <raw-name> direct|code_mode|disabled|inherit | remove | inherit]';

type Agent = { kind: 'root' } | { kind: 'named'; name: string };
export type PolicyEdit = { kind: 'tool'; name: string; exposure: SourcePolicyDocument['exposure'] | 'inherit' } | { kind: 'inspect' } | { kind: 'remove' } | {
  kind: 'set'; exposure: SourcePolicyDocument['exposure']; selection?: SourcePolicyDocument['selection'];
};

function parse(words: readonly string[], scope: SourceTarget['kind']): { agent: Agent; id: string; edit: PolicyEdit } {
  const [kind, first, second] = words;
  const agent: Agent = kind === 'root' ? { kind } : kind === 'agent' && first ? { kind: 'named', name: first } : invalid();
  const id = agent.kind === 'root' ? first : second;
  if (!id) return invalid();
  return { agent, id, edit: parsePolicy(words.slice(agent.kind === 'root' ? 2 : 3), agent.kind === 'root' && scope === 'workspace') };
}

export function parsePolicy(words: readonly string[], inherit = false): PolicyEdit {
  const [action, mode, ...names] = words;
  if (action === 'tool' && mode && names.length === 1) {
    const exposure = names[0];
    if (exposure === 'direct' || exposure === 'disabled' || exposure === 'code_mode' || exposure === 'inherit') return { kind: 'tool', name: mode, exposure };
  }
  if (action === undefined) return { kind: 'inspect' };
  if (mode === undefined && (action === 'remove' || action === 'inherit' && inherit)) {
    return { kind: 'remove' };
  }
  if (action !== 'direct' && action !== 'code_mode' && action !== 'disabled') return invalid();
  if (mode === undefined) return { kind: 'set', exposure: action };
  if (mode === 'all' && names.length === 0) return { kind: 'set', exposure: action, selection: 'all' };
  const [firstName, ...otherNames] = names;
  if (mode === 'exact' && firstName && otherNames.every(Boolean) && new Set(names).size === names.length) {
    return { kind: 'set', exposure: action, selection: [firstName, ...otherNames] };
  }
  throw new Error('Source selection expects all or exact with one or more distinct, nonempty tool names. Use disabled to keep the selection without granting access.');
}

export function changePolicy(current: SourcePolicyDocument | undefined, edit: Exclude<PolicyEdit, { kind: 'inspect' }>): SourcePolicyDocument | null {
  if (edit.kind === 'remove') return null;
  if (edit.kind === 'tool' && !current) throw new Error('Select this source before configuring individual tools.');
  const selection = edit.kind === 'set' && edit.selection || current?.selection || 'all';
  const overrides = new Map(Object.entries(current?.tool_exposure ?? {}));
  if (edit.kind === 'tool') {
    if (edit.exposure === 'inherit') overrides.delete(edit.name);
    else overrides.set(edit.name, edit.exposure);
  }
  if (selection !== 'all' && [...overrides.keys()].some(name => !selection.includes(name))) {
    throw new Error('Exact selection excludes a tool override. Reset it to inherit first.');
  }
  return { exposure: edit.kind === 'set' ? edit.exposure : current!.exposure, selection,
    ...(overrides.size && { tool_exposure: Object.fromEntries(overrides) }) };
}

function invalid(): never {
  throw new Error(`Usage: /settings [user | workspace ["<canonical absolute path>"]] ${sourcePolicyUsage}`);
}

function policyOf(sources: Readonly<Record<string, SourcePolicyDocument>> | null | undefined, id: string) {
  return sources && Object.hasOwn(sources, id) ? sources[id] : undefined;
}

function observe(source: SourceSettings, agent: Agent, id: string) {
  const scope = source.target.kind;
  if (agent.kind === 'root') {
    const document = source[scope];
    return {
      revision: document?.revision,
      writable: document?.authored != null,
      authored: policyOf(document?.authored?.agent?.tools?.sources, id),
      resolved: policyOf(source.resolved?.agent?.tools?.sources, id),
      diagnostic: document?.diagnostic ?? source.prospective_diagnostic ?? undefined,
    };
  }
  const local = source.agents.find(row => row.name === agent.name && row.scope === scope)?.source;
  const inherited = !local && scope === 'workspace' ? source.agents.find(row => row.name === agent.name && row.scope === 'user')?.source : undefined;
  const profile = local ?? inherited;
  return {
    revision: local?.revision,
    profile: local?.authored ?? undefined,
    authored: policyOf(local?.authored?.tools?.sources, id),
    resolved: policyOf(profile?.authored?.tools?.sources, id),
    diagnostic: profile?.diagnostic ?? undefined,
    inherited: inherited !== undefined,
  };
}

export async function editSourcePolicy({ words, target, read, write }: {
  words: readonly string[]; target: SourceTarget; read: () => Promise<SourceSettings>;
  write: (revision: string, mutation: SourceMutation) => Promise<string>;
}): Promise<CommandOutcome> {
  const { agent, id, edit } = parse(words, target.kind);
  const source = await read();
  const current = observe(source, agent, id);
  const title = `${agent.kind === 'root' ? 'Root Agent' : `Agent ${agent.name}`} · ${id}`;
  let saved: string | undefined;
  let observed = source;
  if (edit.kind !== 'inspect') {
    if (!current.revision || (agent.kind === 'root' ? !('writable' in current && current.writable) : !('profile' in current && current.profile))) {
      return transient('error', current.diagnostic ?? (agent.kind === 'named'
        ? 'This scope has no editable profile for that Agent. Edit the profile in its owning scope or create a Workspace profile.'
        : 'The configuration document is unavailable for editing.'));
    }
    const authored = changePolicy(current.authored ?? current.resolved, edit);
    let mutation: SourceMutation;
    if (agent.kind === 'root') mutation = { kind: 'config', mutation: { unit: 'source_tools', id, authored } };
    else {
      const profile = current.profile;
      if (!profile) return transient('error', 'The Agent profile is unavailable for editing.');
      const sources = new Map(Object.entries(profile.tools?.sources ?? {}));
      if (authored) sources.set(id, authored);
      else sources.delete(id);
      mutation = { kind: 'agent', name: agent.name, authored: { ...profile, tools: { ...profile.tools, sources: Object.fromEntries(sources) } } };
    }
    saved = await write(current.revision, mutation);
    try {
      observed = await read();
    } catch (error) {
      return inspect(title, `Saved at configuration revision ${saved}. Could not reread the configuration.\n${String(error)}`);
    }
  }
  const result = observe(observed, agent, id);
  return inspect(title, [
    saved ? `Saved at configuration revision ${saved}.` : undefined,
    JSON.stringify({
      scope: observed.target,
      ...(agent.kind === 'named' ? { inherited_profile: result.inherited } : {}),
      authored: result.authored ?? null,
      resolved: result.resolved ?? null,
      diagnostic: result.diagnostic,
      ...(agent.kind === 'root' ? { application: observed.application?.units.capabilities ?? null } : {}),
    }, null, 2),
    agent.kind === 'named' ? 'Source policy changes apply to newly created Agents.' : undefined,
  ].filter(Boolean).join('\n'));
}
