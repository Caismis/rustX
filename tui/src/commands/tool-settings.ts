import type {
  AgentInspection, ConfigMutation, NamedAgentProfileDocument, ResourcePermissionSet,
  SourceMutation, SourceSettings, SourceTarget, WorkflowFileDocument, WorkflowNodeAddress, WorkflowNodeDefinition,
} from '../../../protocol/app-server/v108.ts';
import { checkWorkflowDocument, readWorkflowSource, withWorkflowDocument, type WorkflowRequest } from '../../../protocol/app-server/workflow-documents.ts';
import type { AppServerClient } from '../app-server/client.ts';
import { effectiveTools } from './effective-tools.ts';
import { inspect, type CommandOutcome } from './outcome.ts';
const childHelp = [
  'Role capabilities · inherit | clear | readonly | capabilities <read | edit | terminal [background] | extensions>…',
  'Use clear for no business tools. Inherit removes the selection. Background requires terminal.',
  'Append save or discard to the same target.',
].join('\n');
const workflowHelp = 'Choose profile <id> or inherit for general-purpose. Append save or discard to the same target.';

const help = [
  '/settings user|workspace ["/directory"] tools root | agent [role] | workflow <id> [node-number]',
  'Append an edit below. Root accepts time on|off [timezone] or time inherit. Agent and Workflow edits update a draft. Append save or discard to that same target.',
  childHelp,
  workflowHelp,
  'MCP access · /settings … tools mcp <id> pause|resume|all|none|exact <tool>…|resources on|off|inherit',
  'Shared MCP editor · /settings … tools permissions <id> server|tool <raw-name> [inherit | <plan> <automatic> <full_access>]',
  'Each permission is default, allow, ask or deny. Quote exact names with spaces. Resource reads are independent of tool selection.',
  'Saved choices apply at the next admission. /tools effective [agent-id] shows frozen routes.',
  'Removing Bash or a Profile leaves existing Jobs and Agents running. Use /jobs supervised or /agents to inspect them.',
].join('\n');

function invalid(): never { throw new Error(help); }
function own<T>(table: Record<string, T> | null | undefined, key: string) {
  return table && Object.hasOwn(table, key) ? table[key] : undefined;
}

type Capability = NonNullable<NamedAgentProfileDocument['capabilities']>[number];
type AgentNode = Extract<WorkflowNodeDefinition, { type: 'agent' }>;
type Draft = { key: string; revision: string } & (
  | { kind: 'agent'; name: string; profile: NamedAgentProfileDocument }
  | { kind: 'workflow'; id: string; document: WorkflowFileDocument; address: WorkflowNodeAddress }
);

function capability(token: string): Capability {
  switch (token) {
    case 'read': case 'edit': case 'terminal': case 'background': case 'extensions': return token;
    default: return invalid();
  }
}

function editRole(profile: NamedAgentProfileDocument, [action, ...tokens]: string[]) {
  if (action === 'capabilities' && tokens.length) {
    const selected = tokens.map(capability);
    if (new Set(selected).size !== selected.length) throw new Error('Select each capability once.');
    if (selected.includes('background') && !selected.includes('terminal')) throw new Error('Background requires terminal.');
    profile.capabilities = selected;
  } else if (tokens.length) invalid();
  else if (action === 'inherit') delete profile.capabilities;
  else if (action === 'clear') profile.capabilities = [];
  else if (action === 'readonly') profile.capabilities = ['read'];
  else invalid();
}

function time(words: string[], timezone?: string | null) {
  const [, state, zone] = words;
  if (words.length > 3 || state !== 'on' && state !== 'off') invalid();
  return { enabled: state === 'on', timezone: zone ?? timezone ?? undefined };
}
function rootEdit(source: SourceSettings, words: string[]): ConfigMutation {
  const [action, key] = words;
  const layer = source[source.target.kind]?.authored?.agent;
  const reset = key === 'inherit' && words.length === 2;
  switch (action) {
    case 'time': return { unit: 'time', authored: reset ? null : time(words, layer?.context?.time?.timezone ?? source.resolved?.agent?.context?.time?.timezone) };
    default: return invalid();
  }
}

function permission(value?: string): ResourcePermissionSet['plan'] {
  if (value === 'default' || value === 'ask' || value === 'allow' || value === 'deny') return value;
  return invalid();
}

type Write = (revision: string, mutation: SourceMutation) => Promise<string>;
async function mcpAccess(source: SourceSettings, words: string[], write: Write) {
  const [id, action, ...names] = words;
  if (!id || (names.length && action !== 'exact' && action !== 'resources')) invalid();
  const workspace = source.target.kind === 'workspace';
  const view = workspace ? source.workspace_mcp : source.user_mcp;
  if (!view?.authored) throw new Error('MCP settings unavailable.');
  const local = own(view.authored, id);
  const global = workspace ? own(source.user_mcp.authored, id) : undefined;
  if (!local && !global) throw new Error('Unknown MCP server.');
  const server = local ?? { definition: { inherit: true, resources: !!global?.definition.resources }, retained_env: [], retained_headers: [] };
  const definition = { ...server.definition };
  switch (action) {
    case 'inherit':
      if (!workspace || !local?.definition.inherit) invalid();
      return saved(await write(view.revision, { kind: 'mcp', id, authored: null }));
    case 'pause': case 'resume': definition.paused = action === 'pause'; break;
    case 'all': delete definition.selection; break;
    case 'none': definition.selection = []; break;
    case 'exact':
      if (!names.length || names.some(name => !name.trim()) || new Set(names).size !== names.length) invalid();
      definition.selection = names;
      break;
    case 'resources':
      if (names.length !== 1 || !['on', 'off'].includes(names[0]!)) invalid();
      definition.resources = names[0] === 'on';
      break;
    default: return invalid();
  }
  return saved(await write(view.revision, { kind: 'mcp', id, authored: { ...server, definition } }));
}

async function permissions(source: SourceSettings, words: string[], write: Write) {
  const [id, level, name] = words;
  if (!id || level !== 'server' && level !== 'tool' || level === 'tool' && !name) invalid();
  const raw_tool = level === 'tool' ? name : undefined;
  const modes = words.slice(raw_tool ? 3 : 2);
  const scope = source.target.kind;
  const mcp = scope === 'workspace' ? source.workspace_mcp : source.user_mcp;
  const config = source[scope];
  const plugin = /^plugin:([^:]+):(.+)$/.exec(id);
  const binding = plugin?.[1], raw_server = plugin?.[2];
  const server = own(mcp?.authored, id);
  const policy = binding && raw_server ? own(own(config?.authored?.plugin_packages, binding)?.mcp, raw_server) : server?.definition;
  if (!modes.length) return inspect(`MCP · ${id} · ${scope}`, JSON.stringify({
    binding: binding ? own(config?.authored?.plugin_packages, binding) : undefined,
    scope, source: id, raw_tool,
    selection: policy?.selection ?? 'all', resources: !!policy?.resources, paused: !!server?.definition.paused,
    server: policy?.permissions ?? 'inherited',
    tools: policy?.tools ?? {}, effective: own(source.prospective_resources?.main?.routes.sources, id) }, null, 2));
  const permissions = modes.length === 1 && modes[0] === 'inherit' ? null : modes.length === 3 ? {
    plan: permission(modes[0]), automatic: permission(modes[1]), full_access: permission(modes[2]),
  } : invalid();
  if (binding && raw_server && config) {
    return saved(await write(config.revision, { kind: 'config', mutation: { unit: 'plugin_mcp_policy', binding, raw_server, raw_tool, permissions } }));
  }
  if (!mcp || !server) throw new Error('Edit the MCP definition in its owning scope.');
  const definition = structuredClone(server.definition);
  if (!raw_tool) definition.permissions = permissions;
  else if (permissions) definition.tools = { ...definition.tools, [raw_tool]: { permissions } };
  else if (definition.tools) delete definition.tools[raw_tool];
  return saved(await write(mcp.revision, { kind: 'mcp', id, authored: { ...server, definition } }));
}

function saved(revision: string) {
  return inspect('Tool settings', `Saved revision ${revision}. Applies at the next admission. Inspect /tools effective for frozen routes.`);
}
function nodeAt(document: WorkflowFileDocument, address: WorkflowNodeAddress): AgentNode {
  let block = document.block;
  for (const step of address.block) {
    const node = own(block.nodes, step.node);
    if (!node || node.type !== 'iteration' && node.type !== 'loop') invalid();
    block = node.body;
  }
  const node = own(block.nodes, address.node);
  if (node?.type !== 'agent') invalid();
  return node;
}

function selection(profile: NamedAgentProfileDocument) {
  const caps = profile.capabilities;
  if (!caps) return 'Inherited capabilities';
  if (!caps.length) return 'No business tools';
  if (caps.length === 1 && caps[0] === 'read') return 'Read-only';
  return caps.filter(token => token !== 'background')
    .map(token => token === 'terminal' && caps.includes('background') ? 'terminal (background enabled)' : token).join(' · ');
}

/** One revision-bound draft per dispatcher. Moving to a different target cannot save it. */
export class ToolSettings {
  #draft?: Draft;
  #busy = false;

  async run(client: AppServerClient, target: SourceTarget, words: string[], read: () => Promise<SourceSettings>, write: Write): Promise<CommandOutcome> {
    if (this.#busy) throw new Error('A tool settings operation is still in progress.');
    this.#busy = true;
    try {
      return await this.#edit(client, target, words, read, write);
    } finally {
      this.#busy = false;
    }
  }

  async #edit(client: AppServerClient, target: SourceTarget, words: string[], read: () => Promise<SourceSettings>, write: Write): Promise<CommandOutcome> {
    const [kind, name, index] = words;
    if (!kind || kind === 'help') return inspect('Tool settings', help);
    const request: WorkflowRequest = (operation, expected) => client.call(operation.method, operation.params, expected);
    const count = kind === 'workflow' ? 3 : kind === 'agent' ? 2 : 1;
    const key = JSON.stringify([target, ...words.slice(0, count)]);
    const edit = words.slice(count);
    const draft = this.#draft?.key === key ? this.#draft : undefined;
    if (this.#draft && !draft && edit.length && (kind === 'workflow' || kind === 'agent')) {
      throw new Error('Save or discard the current draft before editing another Agent.');
    }
    if (edit[0] === 'save' || edit[0] === 'discard') {
      if (!draft || edit.length !== 1) throw new Error('No matching draft.');
      if (edit[0] === 'discard') { this.#draft = undefined; return inspect('Tool settings', 'Draft discarded.'); }
      const revision = draft.kind === 'agent' ? await write(draft.revision, { kind: 'agent', name: draft.name, authored: draft.profile })
        : await withWorkflowDocument(client, request, target, draft.document, reference => write(draft.revision,
          { kind: 'workflow', id: draft.id, edit: { operation: 'replace', document: reference } }));
      if (this.#draft === draft) this.#draft = undefined;
      return saved(revision);
    }
    if (kind === 'workflow' && name) {
      const workflow = await readWorkflowSource(client, request, target, name);
      const { agent_nodes } = workflow.vocabulary;
      if (!index) return inspect('Workflow Agents', agent_nodes.map((node, i) => `${i + 1}. ${node.profile ?? 'general-purpose'} · ${JSON.stringify(node.address)}`).join('\n') || 'No inspected Agent nodes.');
      const selected = draft?.kind === 'workflow'
        ? agent_nodes.find(entry => JSON.stringify(entry.address) === JSON.stringify(draft.address))
        : agent_nodes[Number(index) - 1];
      if (!selected || !workflow.document) throw new Error('Workflow Agent unavailable.');
      if (draft && draft.revision !== workflow.revision) throw new Error('Workflow changed. Discard the stale draft.');
      const document = structuredClone(draft?.kind === 'workflow' ? draft.document : workflow.document);
      const node = nodeAt(document, selected.address);
      if (!edit.length && !draft) return inspect('Workflow Agent', [JSON.stringify(node, null, 2),
        `Entry permissions · ${selected.permission_origin ?? 'unknown'} · ${JSON.stringify(selected.permissions)}`,
        effectiveTools(selected.inspection, `Saved · ${selected.profile ?? 'general-purpose'}`), workflowHelp].join('\n'));
      if (edit.length) {
        if (edit[0] === 'inherit' && edit.length === 1) delete node.profile;
        else if (edit[0] === 'profile' && edit[1] && edit.length === 2) node.profile = edit[1];
        else invalid();
      }
      const report = await checkWorkflowDocument(client, request, target, name, document);
      const projected = report.agent_nodes.find(entry => JSON.stringify(entry.address) === JSON.stringify(selected.address));
      if (report.structure.status !== 'valid') throw new Error(JSON.stringify(report.structure.diagnostic));
      this.#draft = { kind, id: name, key, document, revision: workflow.revision, address: selected.address };
      return inspect('Workflow draft', [JSON.stringify(node, null, 2), workflowHelp, JSON.stringify(report.dependencies), effectiveTools(projected?.inspection, 'Candidate')].join('\n'));
    }
    const source = await read();
    const resources = source.prospective_resources;
    if (kind === 'mcp') return mcpAccess(source, words.slice(1), write);
    if (kind === 'permissions') return permissions(source, words.slice(1), write);
    const mode = source.prospective_approval_mode;
    if (kind === 'root') {
      const layer = source[target.kind];
      if (!edit.length) return inspect('Root · Effective Tools', [effectiveTools(resources?.main, 'Saved · next admission', mode), source.prospective_diagnostic,
        JSON.stringify({ authored: layer?.authored?.agent, application: source.application?.units.capabilities }, null, 2), help].filter(Boolean).join('\n'));
      if (!layer?.authored) throw new Error('Root source unavailable.');
      return saved(await write(layer.revision, { kind: 'config', mutation: rootEdit(source, edit) }));
    }
    if (kind !== 'agent') invalid();
    if (!name) {
      const roles = source.agents.filter(row => row.scope === target.kind);
      return inspect('Agent roles', [
        `Built-in ${source.builtin_agents.length}`,
        ...source.builtin_agents.map(({ name: id, profile }) =>
          `${profile.name ?? id} · ${id === 'general-purpose' ? 'Default' : id} · ${selection(profile)} · ${profile.description}`),
        `Installed ${roles.length} · ${target.kind}`,
        ...roles.map(({ name: id, source: row }) => row.authored
          ? `${id} · ${selection(row.authored)} · ${row.authored.description}`
          : `${id} · ${row.diagnostic ?? 'Unavailable'} · Repair ${row.path}`),
        'Append the role ID to inspect it.',
      ].join('\n'));
    }
    const local = source.agents.find(row => row.scope === target.kind && row.name === name)?.source;
    const agent: AgentInspection | undefined = own(resources?.agents, name);
    const builtin = source.builtin_agents.find(row => row.name === name);
    if (builtin) {
      if (edit.length) throw new Error('Built-in roles are read-only.');
      return inspect(`Built-in role · ${builtin.profile.name ?? name}`, [builtin.profile.description, selection(builtin.profile),
        builtin.profile.instructions, effectiveTools(agent, 'Saved · future Agent', mode)].join('\n'));
    }
    if (!edit.length && !draft) return inspect(`Role · ${name}`, [effectiveTools(agent, 'Saved · future Agent', mode),
      local?.authored ? JSON.stringify(local.authored, null, 2) : local?.diagnostic ?? 'Edit in the role’s owning scope.',
      local?.authored && selection(local.authored), source.prospective_diagnostic, childHelp].filter(Boolean).join('\n'));
    if (!local?.authored) throw new Error('Edit in the role’s owning scope.');
    if (draft && draft.revision !== local.revision) throw new Error('Profile changed. Discard the stale draft.');
    const profile = structuredClone(draft?.kind === 'agent' ? draft.profile : local.authored);
    if (edit.length) editRole(profile, edit);
    this.#draft = { kind, name, key, revision: local.revision, profile };
    return inspect(`Role draft · ${name}`, [selection(profile), JSON.stringify(profile, null, 2), childHelp,
      'Saved routes below remain in effect until the draft is saved and a new Agent is admitted.',
      effectiveTools(agent, 'Saved Profile', mode)].join('\n'));
  }
}
