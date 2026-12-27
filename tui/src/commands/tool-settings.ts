import type {
  AgentInspection, ConfigMutation, NamedAgentProfileDocument, ResourcePermissionSet,
  SourceMutation, SourceSettings, SourceTarget, WorkflowAgentChoices, WorkflowFileDocument, WorkflowNodeAddress, WorkflowNodeDefinition,
} from '../../../protocol/app-server/v105.ts';
import { checkWorkflowDocument, readWorkflowSource, withWorkflowDocument, type WorkflowRequest } from '../../../protocol/app-server/workflow-documents.ts';
import type { AppServerClient } from '../app-server/client.ts';
import { effectiveTools } from './effective-tools.ts';
import { inspect, type CommandOutcome } from './outcome.ts';
import { changePolicy, parsePolicy } from './source-policy.ts';

const childHelp = [
  'mode direct|hybrid|code_only · native <name> direct|code_mode|disabled|remove',
  'source <id> direct|code_mode|disabled [all|exact <raw-name>…] · source <id> tool <raw-name> direct|code_mode|disabled|inherit · source <id> remove',
  'time on|off [timezone] · Profile and Workflow only · skills none|exact <name>…',
  'Draft actions · copy root | copy agent <name> | clear | readonly | save | discard',
  'Permission settings · /settings … tools permissions <id> server or /settings … approval',
].join('\n');

const help = [
  '/settings user|workspace ["/directory"] tools root | agent <profile> | workflow <id> [node-number]',
  'Append an edit below. Root accepts time on|off [timezone] or time inherit. Agent and Workflow edits update a draft. Append save or discard to that same target.',
  'mode direct|hybrid|code_only · native <name> direct|code_mode|disabled|remove',
  childHelp,
  'Workflow can inherit tools|skills|context from its Profile.',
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

type Selection = NonNullable<NamedAgentProfileDocument['tools']>;
type AgentNode = Extract<WorkflowNodeDefinition, { type: 'agent' }>;
type Draft = { key: string; revision: string } & (
  | { kind: 'agent'; name: string; profile: NamedAgentProfileDocument }
  | { kind: 'workflow'; id: string; document: WorkflowFileDocument; address: WorkflowNodeAddress }
);

type ToolChoices = Pick<WorkflowAgentChoices, 'main' | 'agents'>;
function configured(resources: ToolChoices | null | undefined, name?: string) {
  return name === undefined ? resources?.main : own(resources?.agents, name);
}

function selectionDraft(tools: Selection, words: string[], resources?: ToolChoices | null): Selection {
  const [action, key, value, ...rest] = words;
  switch (action) {
    case 'copy': {
      if (rest.length || !(key === 'root' && !value || key === 'agent' && value)) invalid();
      const from = configured(resources, value);
      if (!from) throw new Error('Source Profile inspection unavailable.');
      const { mode, sources } = from;
      const native = { ...from.native };
      delete native.goal;
      delete native.scheduler;
      return structuredClone({ mode, native, sources });
    }
    case 'clear': case 'readonly': {
      if (key) invalid();
      return { mode: tools.mode, native: action === 'clear' ? {} : { read: 'direct', grep: 'direct', find: 'direct', ls: 'direct' }, sources: {} };
    }
    case 'mode':
      if (value || key !== 'hybrid' && key !== 'direct' && key !== 'code_only') invalid();
      return { ...tools, mode: key };
    case 'native': {
      if (!key || rest.length || !['read', 'write', 'edit', 'grep', 'find', 'ls', 'bash', 'ask_user_question', 'present', 'todo', 'goal', 'scheduler'].includes(key)) invalid();
      const native = { ...tools.native };
      if (value === 'remove') delete native[key];
      else if (value === 'direct' || value === 'code_mode' || value === 'disabled') native[key] = value;
      else invalid();
      return { ...tools, native };
    }
    case 'source': {
      if (!key) invalid();
      const edit = parsePolicy(words.slice(2));
      if (edit.kind === 'inspect') invalid();
      const sources = { ...tools.sources };
      const next = changePolicy(own(sources, key), edit);
      if (!next) delete sources[key];
      else return { ...tools, sources: { ...sources, [key]: next } };
      return { ...tools, sources };
    }
    default: return invalid();
  }
}

function skills(words: string[]) {
  if (words.length === 1 && words[0] === 'all') return 'all' as const;
  if (words.length === 1 && words[0] === 'none') return [];
  if (words[0] === 'exact' && words.length > 1 && words.slice(1).every(Boolean)) return words.slice(1);
  return invalid();
}
function time(words: string[], timezone?: string | null) {
  const [, state, zone] = words;
  if (words.length > 3 || state !== 'on' && state !== 'off') invalid();
  return { enabled: state === 'on', timezone: zone ?? timezone ?? undefined };
}
function editChild(child: NamedAgentProfileDocument | AgentNode, words: string[], resources?: ToolChoices | null) {
  const [action, name] = words;
  if (action === 'inherit' && 'type' in child && words.length === 2 && (name === 'tools' || name === 'skills' || name === 'context')) {
    delete child[name];
  } else if (action === 'time') {
    child.context = { time: time(words, child.context?.time?.timezone) };
  } else if (action === 'skills') {
    const selection = skills(words.slice(1));
    if ('type' in child) child.skills = selection === 'all' ? invalid() : selection;
    else child.skills = selection;
  } else {
    if (action === 'native' && (name === 'goal' || name === 'scheduler')) invalid();
    const inherited = 'type' in child ? configured(resources, child.profile) : undefined;
    child.tools = selectionDraft(child.tools ?? inherited ?? {}, words, resources);
  }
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

function preview(child: NamedAgentProfileDocument | AgentNode) {
  const wrapper = child.tools?.mode;
  return [JSON.stringify({ tools: child.tools, skills: child.skills, context: child.context }, null, 2),
    `Code Mode · ${wrapper ?? 'native default or inherited'} · Todo · ${child.tools?.native?.todo ?? 'disabled or inherited'}`,
    'Copy omits Goal, Scheduler, delegation, permissions, bindings, Skills and time settings.',
    'Background Bash requires Job controls. Resources depend on All sources. Agent controls require delegation. The read-only preset limits ordinary builtins only.',
    'Code Mode follows the selected mode. Append save to commit or discard to abandon this draft.'].join('\n');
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
      const { agent_nodes, resources } = workflow.vocabulary;
      if (!index) return inspect('Workflow Agents', agent_nodes.map((node, i) => `${i + 1}. ${node.profile} · ${JSON.stringify(node.address)}`).join('\n') || 'No inspected Agent nodes.');
      const selected = draft?.kind === 'workflow'
        ? agent_nodes.find(entry => JSON.stringify(entry.address) === JSON.stringify(draft.address))
        : agent_nodes[Number(index) - 1];
      if (!selected || !workflow.document) throw new Error('Workflow Agent unavailable.');
      if (draft && draft.revision !== workflow.revision) throw new Error('Workflow changed. Discard the stale draft.');
      const document = structuredClone(draft?.kind === 'workflow' ? draft.document : workflow.document);
      const node = nodeAt(document, selected.address);
      if (!edit.length && !draft) return inspect('Workflow Agent', [JSON.stringify(node, null, 2),
        `Entry permissions · ${selected.permission_origin ?? 'unknown'} · ${JSON.stringify(selected.permissions)}`,
        effectiveTools(selected.inspection, `Saved · ${selected.profile}`), childHelp, 'inherit tools|skills|context restores the selected Profile dimension.'].join('\n'));
      if (edit.length) editChild(node, edit, resources);
      const report = await checkWorkflowDocument(client, request, target, name, document);
      const projected = report.agent_nodes.find(entry => JSON.stringify(entry.address) === JSON.stringify(selected.address));
      if (report.structure.status !== 'valid') throw new Error(JSON.stringify(report.structure.diagnostic));
      this.#draft = { kind, id: name, key, document, revision: workflow.revision, address: selected.address };
      return inspect('Workflow draft', [preview(node), JSON.stringify(report.dependencies), effectiveTools(projected?.inspection, 'Candidate')].join('\n'));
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
    if (kind !== 'agent' || !name) invalid();
    const local = source.agents.find(row => row.scope === target.kind && row.name === name)?.source;
    const agent: AgentInspection | undefined = own(resources?.agents, name);
    if (!edit.length && !draft) return inspect(`Profile · ${name}`, [effectiveTools(agent, 'Saved · future Agent', mode),
      local?.authored ? JSON.stringify(local.authored, null, 2) : local?.diagnostic ?? 'Edit in the Profile’s owning scope.', source.prospective_diagnostic, childHelp, 'Profiles can also select skills all.'].filter(Boolean).join('\n'));
    if (!local?.authored) throw new Error('Edit in the Profile’s owning scope.');
    if (draft && draft.revision !== local.revision) throw new Error('Profile changed. Discard the stale draft.');
    const profile = structuredClone(draft?.kind === 'agent' ? draft.profile : local.authored);
    if (edit.length) editChild(profile, edit, resources && {
      main: resources.main?.tool_selection,
      agents: Object.fromEntries(Object.entries(resources.agents).map(([id, entry]) => [id, entry.tool_selection])),
    });
    this.#draft = { kind, name, key, revision: local.revision, profile };
    return inspect(`Profile draft · ${name}`, [preview(profile),
      'Saved routes below remain in effect until the draft is saved and a new Agent is admitted.',
      effectiveTools(agent, 'Saved Profile', mode)].join('\n'));
  }
}
