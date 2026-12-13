import type {
  AgentInspection, ConfigMutation, NamedAgentProfileDocument, ResourcePermissionSet,
  SourceMutation, SourceSettings, SourceTarget, WorkflowAgentChoices, WorkflowFileDocument, WorkflowNodeAddress, WorkflowNodeDefinition,
} from '../../../protocol/app-server/v91.ts';
import { checkWorkflowDocument, readWorkflowSource, withWorkflowDocument, type WorkflowRequest } from '../../../protocol/app-server/workflow-documents.ts';
import type { AppServerClient } from '../app-server/client.ts';
import { effectiveTools } from './effective-tools.ts';
import { inspect, type CommandOutcome } from './outcome.ts';
import { changePolicy, parsePolicy } from './source-policy.ts';

const childHelp = [
  'codemode off|on|only · builtin <name> direct|code_mode|disabled|remove · derived jobs|mcp_resources direct|code_mode|automatic',
  'source <id> direct|code_mode|disabled [all|exact <raw-name>…] · source <id> tool <raw-name> direct|code_mode|disabled|inherit · source <id> remove',
  'extension todo on|off [direct|code_mode|automatic] · extension agent_status on|off · skills none|exact <name>…',
  'Draft actions · copy root | copy agent <name> | clear | readonly | save | discard',
  'Permission settings · /settings … tools permissions <id> server or /settings … approval',
].join('\n');

const help = [
  '/settings user|workspace ["/directory"] tools root | agent <profile> | workflow <id> [node-number]',
  'Append an edit below. Root edits save immediately. Agent and Workflow edits update a draft. Append save or discard to that same target.',
  'codemode off|on|only · builtin <name> direct|code_mode|disabled|remove · derived jobs|agents|mcp_resources direct|code_mode|automatic',
  childHelp,
  'Root extensions · extension goal|scheduler on|off [direct|code_mode|automatic] · skills all for Root or Profile',
  'Root can reset a unit with inherit. Goal and Scheduler are Root only. /plugins manages binding, pin, disable and restore.',
  'Workflow can inherit tools|skills|plugins from its Profile.',
  'Shared MCP editor · /settings … tools permissions <id> server|tool <raw-name> [inherit | <plan> <automatic> <full_access>]',
  'Each permission is default, allow, ask or deny. Quote exact names with spaces. Resources follow server selection independently of tool overrides.',
  'Saved choices apply at the next admission. /tools effective [agent-id] shows frozen routes.',
  'Disabling Scheduler removes Agent management access. Existing schedules still run. Use /schedules to pause or delete them.',
  'Disabling Goal disarms pursuit. Use /goal resume after enabling it again. Todo and Code Mode keep saved state while off.',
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

/** Copy selection data once. No extension, permission or binding is part of this operation. */
function selectionDraft(tools: Selection, words: string[], resources?: ToolChoices | null): Selection {
  const [action, key, value, ...rest] = words;
  switch (action) {
    case 'copy': {
      if (rest.length || !(key === 'root' && !value || key === 'agent' && value)) invalid();
      const from = configured(resources, value);
      if (!from) throw new Error('Source Profile inspection unavailable.');
      const { codemode, builtin, derived, sources } = from;
      const preferences = { ...derived };
      delete preferences.agents;
      return structuredClone({ codemode, builtin, derived: preferences, sources });
    }
    case 'clear': case 'readonly': {
      if (key) invalid();
      return { codemode: tools.codemode, builtin: action === 'clear' ? {} : { read: 'direct', grep: 'direct', find: 'direct', ls: 'direct' }, derived: {}, sources: {} };
    }
    case 'codemode':
      if (value || key !== 'on' && key !== 'off' && key !== 'only') invalid();
      return { ...tools, codemode: key };
    case 'builtin': {
      if (!key || rest.length || !['read', 'write', 'edit', 'grep', 'find', 'ls', 'bash', 'ask_user_question', 'present'].includes(key)) invalid();
      const builtin = { ...tools.builtin };
      if (value === 'remove') delete builtin[key];
      else if (value === 'direct' || value === 'code_mode' || value === 'disabled') builtin[key] = value;
      else invalid();
      return { ...tools, builtin };
    }
    case 'derived': {
      if (rest.length || key !== 'jobs' && key !== 'agents' && key !== 'mcp_resources') invalid();
      const derived = { ...tools.derived };
      if (value === 'automatic') delete derived[key];
      else if (value === 'direct' || value === 'code_mode') derived[key] = value;
      else invalid();
      return { ...tools, derived };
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
function extension(words: string[]) {
  const [name, state, exposure, extra] = words;
  if (extra || state !== 'on' && state !== 'off' || name === 'agent_status' && exposure) invalid();
  if (exposure && exposure !== 'direct' && exposure !== 'code_mode' && exposure !== 'automatic') invalid();
  return { enabled: state === 'on', ...(exposure === 'automatic' ? { exposure: undefined } :
    exposure === 'direct' || exposure === 'code_mode' ? { exposure } as const : {}) };
}
function editChild(child: NamedAgentProfileDocument | AgentNode, words: string[], resources?: ToolChoices | null) {
  const [action, name] = words;
  if (action === 'inherit' && 'type' in child && words.length === 2 && (name === 'tools' || name === 'skills' || name === 'plugins')) {
    delete child[name];
  } else if (action === 'extension') {
    const update = extension(words.slice(1));
    if (name === 'todo') child.plugins = { ...child.plugins, todo: { ...child.plugins?.todo, ...update } };
    else if (name === 'agent_status') child.plugins = { ...child.plugins, agent_status: { ...child.plugins?.agent_status, enabled: update.enabled } };
    else invalid();
  } else if (action === 'skills') {
    const selection = skills(words.slice(1));
    if ('type' in child) child.skills = selection === 'all' ? invalid() : selection;
    else child.skills = selection;
  } else {
    if (action === 'derived' && name === 'agents') throw new Error('Delegation is only available to Root.');
    const inherited = 'type' in child ? configured(resources, child.profile) : undefined;
    child.tools = selectionDraft(child.tools ?? inherited ?? {}, words, resources);
  }
}

function rootEdit(source: SourceSettings, words: string[]): ConfigMutation {
  const [action, key, value] = words;
  const layer = source[source.target.kind]?.authored?.agent;
  const local = layer?.tools;
  const reset = key === 'inherit' && words.length === 2;
  switch (action) {
    case 'skills': return { unit: 'skills', authored: reset ? null : skills(words.slice(1)) };
    case 'extension': {
      const edit = value === 'inherit' && words.length === 3 ? null : extension(words.slice(1));
      const inherited = source.resolved?.agent?.plugins;
      if (key === 'agent_status') return { unit: key, authored: edit && { ...(layer?.plugins?.agent_status ?? inherited?.agent_status), enabled: edit.enabled } };
      if (key !== 'todo' && key !== 'goal' && key !== 'scheduler') invalid();
      return { unit: key, authored: edit && { ...(layer?.plugins?.[key] ?? inherited?.[key]), ...edit } };
    }
    case 'codemode': return { unit: 'code_mode', authored: reset ? null : selectionDraft({}, words).codemode };
    case 'builtin': return { unit: 'native_tools', authored: reset ? null : selectionDraft({ builtin: local?.builtin ?? source.resolved?.agent?.tools?.builtin ?? {} }, words).builtin };
    case 'derived': return { unit: 'derived_tools', authored: reset ? null : selectionDraft({ derived: local?.derived ?? {} }, words).derived };
    case 'source': {
      if (!key) invalid();
      const edit = parsePolicy(words.slice(2), source.target.kind === 'workspace');
      if (edit.kind === 'inspect') invalid();
      const current = own(local?.sources, key) ?? own(source.resolved?.agent?.tools?.sources, key);
      return { unit: 'source_tools', id: key, authored: changePolicy(current, edit) };
    }
    default: return invalid();
  }
}

function permission(value?: string): ResourcePermissionSet['plan'] {
  if (value === 'default' || value === 'ask' || value === 'allow' || value === 'deny') return value;
  return invalid();
}

type Write = (revision: string, mutation: SourceMutation) => Promise<string>;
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
    selection: own(source.prospective_resources?.main?.tool_selection.sources, id),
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
  const wrapper = child.tools?.codemode;
  const todo = child.plugins?.todo;
  return [JSON.stringify({ tools: child.tools, skills: child.skills, plugins: child.plugins }, null, 2),
    `Code Mode · ${wrapper ?? 'native default or inherited'} · Todo · ${todo ? todo.enabled ? 'enabled' : 'off' : 'native default or inherited'}`,
    'Copy omits the Root Agent control preference, delegation, permissions, bindings, Skills and extensions.',
    'Jobs depend on Bash. Resources depend on All sources. Agent controls require delegation. The read-only preset limits ordinary builtins only.',
    'Code Mode and enabled extensions can remain available. Append save to commit or discard to abandon this draft.'].join('\n');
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
        effectiveTools(selected.inspection, `Saved · ${selected.profile}`), childHelp, 'inherit tools|skills|plugins restores the selected Profile dimension.'].join('\n'));
      if (edit.length) editChild(node, edit, resources);
      const report = await checkWorkflowDocument(client, request, target, name, document);
      const projected = report.agent_nodes.find(entry => JSON.stringify(entry.address) === JSON.stringify(selected.address));
      if (report.structure.status !== 'valid') throw new Error(JSON.stringify(report.structure.diagnostic));
      this.#draft = { kind, id: name, key, document, revision: workflow.revision, address: selected.address };
      return inspect('Workflow draft', [preview(node), JSON.stringify(report.dependencies), effectiveTools(projected?.inspection, 'Candidate')].join('\n'));
    }
    const source = await read();
    const resources = source.prospective_resources;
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
