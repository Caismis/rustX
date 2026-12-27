import {applicationReceipt} from '../fixture';
import { contentAdvance } from '../fixture';
import { sourceReceipt } from '../fixture';
import { boundedSettings } from "../fixture";
// Deterministic generated-protocol projection, never imported by production.
import { createRoot } from 'react-dom/client';
import { App } from '../../src/app/App';
import { Server, endpoint } from '../fixture';
import { cfg3Application, cfg3Effective, cfg3Source } from '../cfg3-data';
import { RpcFailure } from '../../src/client/errors';
import type { ConfigurationApplication, RuntimeClientEvent, SourceMutation } from '../../../protocol/app-server/v105';
import '../../src/components/ui/coss.css';
import '../../src/presentation/theme/base.css';
import '../../src/presentation/theme/typography.css';
import '../../src/presentation/theme/scrollbar.css';
import '../../src/presentation/theme/shiki.css';
import '../../src/presentation/theme/reset.css';
import '../../src/app/console.css';
const server = new Server(), source = cfg3Source(), effective = cfg3Effective();
// One deterministic variant per page load, named in the query string, so every
// browser reference is a real rendered state of the same fixture:
//   scenario=conflict    a User save meets an external edit (source_conflict)
//   scenario=loading     the User source read never answers
//   scenario=read-error  the User source read fails natively
//   write=held           every source write commits only once the page calls
//                        `rustxReleaseWrites()`, so the browser is observed
//                        while the write is in flight
//   session=preparing|ready|failed  the focused Session's application
const variant = new URLSearchParams(location.search);
// Long identities, endpoints, paths and native diagnostics are part of the
// reference data: narrow layouts are proven against them, never only against
// short names. None of them is a credential; credentials stay redacted.
const longProvider = 'enterprise-inference-gateway-eu-central-primary-with-an-exceptionally-long-provider-identity';
const longModel = 'enterprise-reasoning-model-2026-09-long-context-preview-with-an-exceptionally-long-identity';
source.user.authored!.providers![longProvider] = { protocol: 'openai_responses',
  base_url: 'https://inference-gateway.eu-central-1.enterprise.example.invalid/v1/organizations/rustx-platform-team/deployments/primary',
  credential: { type: 'environment', variable: 'ENTERPRISE_INFERENCE_GATEWAY_EU_CENTRAL_PRIMARY_API_KEY' },
};
source.user.authored!.models![longModel] = { provider: longProvider, id: longModel, context_window: '1048576', max_output_tokens: 65536,
  capabilities: { input_modalities: ['text', 'image'], output_modalities: ['text'], json_schema_output: false } };
source.workspace_guidance = { path: '/workspace/AGENTS.md', authored: 'Run the workspace tests.', revision: 'project-1' };
source.prospective_approval_mode = 'plan';
source.workspace!.authored = { agent_id: 'rustx', agent: { description: 'A native coding assistant', tools: { native: { read: 'direct', find: 'direct', goal: 'direct', todo: 'direct' }, sources: { 'python:analysis': { exposure: 'direct', selection: 'all' } } } }, models: effective.document.models, providers: source.user.authored!.providers };
effective.document.providers = source.user.authored!.providers;
effective.provenance = { 'models.main': { kind: 'workspace', base: '/workspace', document: '/workspace/rustx.toml' }, 'providers.transport': { kind: 'user', base: '/bound', document: '/bound/rustx.toml' } };
effective.resources.definitions = [
 { family: 'skill', name: 'review', valid: true, location: { scope: 'workspace', path: '/workspace/.agents/skills/review/SKILL.md', shadowed: '/home/user/rustx/.agents/skills/review/SKILL.md' } },
 { family: 'skill', name: 'incomplete', valid: false, location: { scope: 'workspace', path: '/workspace/.agents/skills/incomplete/SKILL.md' } },
 { family: 'managed_python', name: 'analysis', valid: true, location: { scope: 'user', path: '/home/user/rustx/.agents/python/analysis' } },
];
effective.resources.definitions.push({ family: 'skill', name: 'repository-wide-architecture-review-with-a-long-package-identity', valid: true, location: { scope: 'user', path: '/home/user/rustx/.agents/skills/repository-wide-architecture-review-with-a-long-package-identity/SKILL.md' } });
effective.resources.resource_diagnostics = [{ subject: { kind: 'resource', family: 'skill', name: 'incomplete' }, file: '/workspace/.agents/skills/incomplete/SKILL.md', field: 'description', reason: 'Missing package description: the SKILL.md front matter must declare a non-empty description before this package can be advertised in the prompt (/workspace/.agents/skills/incomplete/SKILL.md:1:1)' }];
effective.resources.sources = { 'python:analysis': { status: 'unprepared' } };
source.prospective_resources = effective.resources;
source.agents = [{ name: 'reviewer', scope: 'workspace', source: { path: '/workspace/.agents/agents/reviewer.toml', revision: 'agent-1', authored: { description: 'Independent code review', instructions: 'Inspect changed boundaries and report findings.', tools: { native: { read: 'direct', grep: 'direct' } }, skills: ['review'] } } }];
source.resolved = { ...source.user.authored, ...source.workspace!.authored };
server.handlers.set('configuration/sourcesRead', () => {
  if (variant.get('scenario') === 'read-error') throw new RpcFailure({ code: -32000, message: '/bound/rustx.toml is not readable by the App Server process (permission denied while opening the canonical configuration directory /bound)', data: { kind: 'operation_failed' } });
  return { type: 'source_settings', projection:boundedSettings({ ...source, target: { kind: 'user' } }) };
});
if (variant.get('scenario') === 'loading') server.held.add('configuration/sourcesRead');
// Each committed User write advances the revision.
// Scenario variants that shape the acknowledgement override this handler.
let userRevision = 0;
server.handlers.set('configuration/sourceWrite', request => {
  if (request.method !== 'configuration/sourceWrite') throw new Error('Unexpected fixture method');
  if (request.params.mutation.kind === 'global_guidance') {
    source.global_guidance!.authored = request.params.mutation.document;
    source.global_guidance!.revision += '+';
    return { type: 'sources_written', revision: source.global_guidance!.revision, configuration_revision: null };
  }
  source.user.revision = `user-${++userRevision}`;
  return { type: 'sources_written', revision: source.user.revision, configuration_revision: null };
});
// A User save meets an external edit of the same document: native refuses it
// on the exact revision, and the draft and its base survive for review.
if (variant.get('scenario') === 'conflict') server.handlers.set('configuration/sourceWrite', request => {
  if (request.method !== 'configuration/sourceWrite') throw new Error('Unexpected fixture method');
  source.user.revision = 'user-external-edit';
  throw new RpcFailure({ code: -32000, message: 'Conflict', data: { kind: 'source_conflict', scope: 'user', expected: request.params.expected_revision, actual: source.user.revision } });
});
if (variant.get('scenario') === 'provider-save') server.handlers.set('configuration/sourceWrite', request => {
  if (request.method !== 'configuration/sourceWrite' || request.params.expected_revision !== source.user.revision
    || request.params.mutation.kind !== 'config' || request.params.mutation.mutation.unit !== 'provider') throw new Error('Expected a Provider write at the current revision');
  const { id, authored } = request.params.mutation.mutation;
  if (!authored || authored.credential.kind !== 'retain') throw new Error('Expected an icon edit retaining credentials');
  const saved = source.user.authored!.providers![id];
  source.user.authored!.providers![id] = { ...authored, credential: saved.credential };
  source.user.revision = 'user-provider-saved';
  return { type: 'sources_written', revision: source.user.revision, configuration_revision: null };
});
const session = variant.get('session');
if (session) server.handlers.set('session/configuration', () => ({ type: 'session_configuration', projection: applicationReceipt(sessionApplication(session)) }));
/** The focused Session's native application in one banner state. */
function sessionApplication(state: string): ConfigurationApplication {
  const application = cfg3Application();
  if (state === 'preparing') return { ...application, units: { capabilities: { status: 'preparing' }, provider: { status: 'preparing' } } };
  // The failed unit is authored by User and by Workspace B, while the focused
  // Session lives in /workspace/A: owner navigation must open exactly B.
  if (state === 'failed') return { ...application, sources: [{ kind: 'user' }, { kind: 'workspace', directory: '/workspace/B' }], units: { capabilities: { status: 'failed', diagnostic: 'MCP server repository-index failed to start: /usr/local/bin/repository-index-mcp exited with status 127 (command not found) before completing the initialize handshake' }, execution_policy: { status: 'applied'} } };
  return application;
}
// A draft conversation needs the native Session model catalog and prospective
// permission; ordinary Settings references deliberately do not publish these.
if (variant.get('conversation') === 'ready') {
  source.prospective_approval_mode = 'plan';
  const capabilities = { inputModalities: ['text' as const], outputModalities: ['text' as const], jsonSchemaOutput: false };
  source.session_models = { kind: 'available', default_model: { model: 'fixture/model' }, catalog: { models: [{
    model: 'fixture/model', protocol: 'openai_responses', contextWindow: 128000, maxOutputTokens: 8192,
    declaredCapabilities: capabilities, effectiveCapabilities: capabilities, profiles: [],
    credentialSource: { type: 'environment', variable: 'KEY' },
  }] } };
}
// Workspace writes cross the Product Host boundary, not the User RPC socket;
// the counter lets tests observe them.
let workspaceWrites = 0;
(window as unknown as { rustxWorkspaceWrites: () => number }).rustxWorkspaceWrites = () => workspaceWrites;
server.workspaceHost.configureWorkspace = async (_id, _endpoint, operation) => {
  const projection = { ...source, target: { kind: 'workspace' as const, directory: '/workspace' } };
  projection.global_guidance = { ...source.global_guidance!, authored: 'Check release notes.' };
  if (operation.kind === 'write') {
    workspaceWrites++;
    const change = operation.mutation;
    if (variant.get('write') !== 'held' && change.kind === 'workspace_guidance') {
      source.workspace_guidance!.authored = change.document;
      source.workspace_guidance!.revision += '+';
    }
    return { kind: 'write', commit: { acknowledgement: sourceReceipt(projection, change), reread: { status: 'observed', projection } } };
  }
  if (operation.kind === 'model_probe') return { kind: 'model_probe', outcome: 'connected' };
  if (operation.kind === 'mcp_probe') return {kind:'mcp_probe',result:{id:operation.id,revision:operation.expected_revision,outcome:variant.get('scenario') === 'mcp-probe' && operation.id === 'broken' ? 'connection_failed' : 'reachable'}};
  return { kind: operation.kind, projection };
};
if (variant.has('oauth')) {
  const connected = new Set<string>();
  const reply = server.reply.bind(server);
  let settle: (() => void) | undefined;
  server.reply = (request,socket) => {
    if (request.method === 'mcp/oauth' && request.params.action.kind === 'finish') {
      settle = () => reply(request,socket);
    } else reply(request,socket);
  };
  server.handlers.set('mcp/oauth', request => {
    if (request.method !== 'mcp/oauth') throw new Error('Expected OAuth');
    const { id, grant, url, target, action } = request.params;
    const key = JSON.stringify([id, grant, url, target]);
    if (action.kind === 'status' && connected.has(key)) {
      return {type:'mcp_oauth', result:{kind:'insufficient_scope', scopes:['notes:read','notes:write']}};
    }
    if (action.kind === 'begin' && action.scopes?.length) {
      return {type:'mcp_oauth',result:{kind:'login',flow:'upgrade',url:'https://signin.example.invalid/authorize?scope='+action.scopes.join('+')}};
    }
    if (action.kind === 'begin') return {type:'mcp_oauth',result:{kind:'login',flow:'test-flow',url:'https://signin.example.invalid/authorize'}};
    if (action.kind === 'redirect') {
      if (action.redirect !== 'http://127.0.0.1:8123/callback?code=test&state=nonce') return {type:'mcp_oauth',result:{kind:'invalid_redirect'}};
      connected.add(key);
      settle?.();
      return {type:'mcp_oauth',result:{kind:'received'}};
    }
    if (action.kind === 'cancel') settle?.();
    if (action.kind === 'disconnect') connected.delete(key);
    return {type:'mcp_oauth',result:{kind:connected.has(key) ? 'connected' : 'disconnected'}};
  });
}
// MCP catalog browser QA: deterministic save/delete acknowledgements with native-style redaction.
if (variant.get('scenario') === 'mcp') {
  let revision = 0;
  server.handlers.set('configuration/sourceWrite', request => {
    if (request.method !== 'configuration/sourceWrite' || request.params.mutation.kind !== 'mcp') throw new Error('Expected MCP definition write');
    const {id,authored} = request.params.mutation;
    if (authored) {
      const {env,headers,...definition} = authored.definition;
      source.user_mcp.authored![id] = {definition,retained_env:Object.keys(env ?? {}),retained_headers:Object.keys(headers ?? {})};
    } else delete source.user_mcp.authored![id];
    source.user_mcp.revision = `mcp-${++revision}`;
    return {type:'sources_written',revision:sourceReceipt(structuredClone(source), request.params.mutation).revision,configuration_revision:null};
  });
}
if (variant.get('scenario') === 'mcp-scope') {
  source.user_mcp.authored={exa:{definition:{type:'http',url:'https://mcp.exa.ai/mcp'},retained_env:[],retained_headers:[]}};
  source.prospective_resources={...effective.resources,definitions:[{family:'mcp',name:'exa',valid:true,location:{scope:'user',path:source.user_mcp.path}}]};
}
if (variant.get('scenario') === 'mcp-details') {
  source.user_mcp.authored = {
    notes: { definition: { command: 'notes-fixture' }, retained_env: [], retained_headers: [] },
    empty: { definition: { command: 'empty-fixture' }, retained_env: [], retained_headers: [] },
    retry: { definition: { command: 'retry-fixture' }, retained_env: [], retained_headers: [] },
  };
  if (variant.has('tool-rules')) {
    const notes = source.user_mcp.authored.notes!;
    notes.definition.permissions = { plan: 'deny', automatic: 'ask', full_access: 'allow' };
    notes.definition.tools = { previous_tool: { permissions: { plan: 'deny', automatic: 'deny', full_access: 'deny' } } };
    notes.retained_env = ['NOTES_TOKEN'];
    let externalRevision = 0;
    (window as unknown as { rustxEditMcpElsewhere: () => void }).rustxEditMcpElsewhere = () => {
      source.user_mcp.revision = `mcp-external-${++externalRevision}`;
    };
  }
  source.user.authored!.agent = { tools: { sources: { notes: { exposure: 'direct', selection: ['previous_tool'] } } } };
  const icons = [{ src: 'data:image/svg+xml,%3Csvg xmlns=%22http://www.w3.org/2000/svg%22 width=%2216%22 height=%2216%22%3E%3Crect width=%2216%22 height=%2216%22 fill=%22teal%22/%3E%3C/svg%3E' }];
  const tools = [
    { name: 'read_note', description: 'Read the selected note.', icons },
    { name: 'search_notes_with_a_deliberately_long_tool_identity_to_check_narrow_cards', description: 'Find notes that match a text query.' },
  ].map(tool => ({ ...tool, input_schema: { type: 'object' }, result: { type: 'text' as const } }));
  let retryRequests = 0;
  server.handlers.set('tools/catalog', request => {
    if (request.method !== 'tools/catalog' || !request.params.source || request.params.expected_scope !== 'user') throw new Error('Expected the selected Global server');
    const id = request.params.source;
    const failed = id === 'retry' && retryRequests++ === 0;
    return { type: 'workflow_tool_catalog', catalog: { sources: [{
      source_id: id, kind: 'mcp', scope: 'user', state: failed ? 'list_failed' : 'listed', tools: failed || id === 'empty' ? [] : tools,
      server: { name: id, icons },
    }] } };
  });
  if (variant.has('hold-tools')) server.held.add('tools/catalog');
  (window as unknown as { rustxReleaseTools: () => void }).rustxReleaseTools = () => {
    server.held.delete('tools/catalog');
    for (const { request, socket } of server.requests) {
      if (request.method === 'tools/catalog') server.reply(request, socket);
    }
  };
  server.handlers.set('configuration/sourceWrite', request => {
    if (request.method !== 'configuration/sourceWrite') throw new Error('Expected a source write');
    const mutation = request.params.mutation;
    if (mutation.kind === 'config' && mutation.mutation.unit === 'source_tools') {
      const { id, authored } = mutation.mutation;
      const selections = source.user.authored!.agent!.tools!.sources!;
      if (authored == null) delete selections[id];
      else selections[id] = authored;
      source.user.revision += '+';
    } else if (mutation.kind === 'mcp' && mutation.authored) {
      if (variant.has('tool-rules') && request.params.expected_revision !== source.user_mcp.revision) {
        throw new RpcFailure({ code: -32000, message: 'Conflict', data: {
          kind: 'source_conflict', scope: 'user', expected: request.params.expected_revision, actual: source.user_mcp.revision,
        } });
      }
      const { definition, retained_env = [], retained_headers = [] } = mutation.authored;
      source.user_mcp.authored![mutation.id] = { definition, retained_env, retained_headers };
      source.user_mcp.revision += '+';
    } else throw new Error('Unexpected source write');
    return { type: 'sources_written', revision: sourceReceipt(source, mutation).revision, configuration_revision: null };
  });
}
// A held write stays in flight — the User request unanswered, the Workspace
// host call unresolved — until the test releases it. Only then does native
// commit it: the removal is applied, the revision advances and the projection
// the write acknowledges is the one every later read observes.
if (variant.get('write') === 'held') {
  const commit = (scope: 'user' | 'workspace', mutation: SourceMutation) => {
    const view = source[scope]!, authored = view.authored!;
    if (mutation.kind === 'workspace_guidance' && mutation.document === null) {
      delete source.workspace_guidance!.authored;
      source.workspace_guidance!.revision += '+';
      return;
    }
    if (mutation.kind !== 'config' || !('authored' in mutation.mutation) || mutation.mutation.authored !== null) throw new Error('The held-write fixture commits removals only');
    if (mutation.mutation.unit === 'provider') delete authored.providers![mutation.mutation.id];
    else throw new Error(`The held-write fixture has no removal of ${mutation.mutation.unit}`);
    view.revision = `${scope}-committed`;
    source.resolved = { ...source.user.authored, ...source.workspace!.authored };
  };
  server.handlers.set('configuration/sourceWrite', request => {
    if (request.method !== 'configuration/sourceWrite') throw new Error('Unreachable');
    commit('user', request.params.mutation);
    return {type:'sources_written',revision:sourceReceipt({ ...structuredClone(source), target: { kind: 'user' } }).revision,configuration_revision:null};
  });
  server.held.add('configuration/sourceWrite');
  const releases: (() => void)[] = [];
  let workspaceWrites = 0;
  // Workspace writes use the Product Host boundary, not the User RPC socket.
  (window as unknown as { rustxHeldWorkspaceWrites: () => number }).rustxHeldWorkspaceWrites = () => workspaceWrites;
  const configure = server.workspaceHost.configureWorkspace!;
  server.workspaceHost.configureWorkspace = async (id, at, operation) => {
    if (operation.kind === 'write') {
      workspaceWrites++;
      await new Promise<void>(resolve => releases.push(resolve));
      commit('workspace', operation.mutation);
    }
    return configure(id, at, operation);
  };
  const answered = new WeakSet<object>();
  (window as unknown as { rustxReleaseWrites: () => void }).rustxReleaseWrites = () => {
    for (const { request, socket } of server.requests) {
      if (request.method !== 'configuration/sourceWrite' || answered.has(request)) continue;
      answered.add(request); server.reply(request, socket);
    }
    for (const release of releases.splice(0)) release();
  };
}
server.handlers.set('skills/list', request => {
  if (request.method !== 'skills/list') throw new Error('Expected skill catalog');
  return { type: 'skills', authority: 'authoring', page: { data: [{
    catalog: { name: 'review', description: 'Review changes and report findings.', location: '/workspace/.agents/skills/review/SKILL.md' },
    provenance: { name: 'review', source: request.params.target.kind, location: '/workspace/.agents/skills/review/SKILL.md', shadowed: [] },
    metadata_revision: 'review-1', disable_model_invocation: false, enabled_by_default: true,
  }], diagnostics: [], diagnostics_truncated: false, revision: 'skills-1' } };
});
server.handlers.set('session/effectiveConfiguration', () => ({ type: 'effective_configuration', projection: {revision:'fixture',inline:effective,fields:[],collections:[]} }));
// The native requests this page issued, for browser assertions of exact
// identity, ordering and request counts. Test fixture only.
(window as unknown as { rustxNativeRequests: () => unknown[] }).rustxNativeRequests = () => server.requests.map(item => item.request);
(window as unknown as { rustxReplaceAuthority: () => Promise<void> }).rustxReplaceAuthority = async () => { server.authorityId = 'replacement-authority'; await server.connect(); };
// Streams one long answer for Session A through the production client fold,
// one delta per task so every delta can paint. Test fixture only.
(window as unknown as { rustxStream: (deltas: number) => Promise<void> }).rustxStream = async deltas => {
  const deliver = (event: RuntimeClientEvent) => {
    server.cursor++;
    server.socket.deliver({ jsonrpc: '2.0', method: 'session/event', params: { target: server.target('A'), cursor: String(server.cursor), event } });
  };
  deliver({ type: 'attempt_started', attempt_id: 'streamed-attempt' });
  deliver({ type: 'assistant_message_started', attempt_id: 'streamed-attempt', message_id: 'streamed-message', request_id: 'request' });
  for (let delta = 0; delta < deltas; delta++) {
    await new Promise(resolve => setTimeout(resolve));
    deliver(contentAdvance({attempt_id:'streamed-attempt',message_id:'streamed-message',block_index:0,kind:'text',delta:'x'}, delta, delta + 1));
  }
  await new Promise(resolve => setTimeout(resolve));
};

if (variant.get('scenario') === 'mcp-probe') {
  for (const scope of ['user', 'workspace'] as const) {
    source[scope]!.authored!.agent = { tools: { sources: { exa: { exposure: 'direct', selection: 'all' }, broken: { exposure: 'direct', selection: 'all' } } } };
    source[scope === 'user' ? 'user_mcp' : 'workspace_mcp']!.authored = {
      exa:{definition:{url:'https://example.invalid/mcp'},retained_env:[],retained_headers:[]},
      broken:{definition:{command:'missing-mcp'},retained_env:[],retained_headers:[]},
    };
  }
  server.handlers.set('mcp/probe', request => {
    if(request.method !== 'mcp/probe') throw new Error('Expected probe');
    return {type:'mcp_probe',result:{id:request.params.id,revision:request.params.expected_revision,outcome:request.params.id === 'exa' ? 'reachable' : 'connection_failed'}};
  });
}

await server.attached('A');
localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint, openViews: ['A'], route: { kind: 'session', sessionId: 'A' } }));
createRoot(document.getElementById('root')!).render(<App client={server.client} workspaceHost={server.workspaceHost} />);
