import { nativeTool } from '../native-tool-cases';
import { nativeTraceFixture } from '../native-trace-fixture';
import { checkpoint, domainReceipt, settingsReceipt } from '../fixture';
import { createRoot } from 'react-dom/client';
import { traceRecord, requestDetail } from '../trace-fixture';
import { App } from '../../src/app/App';
import { HttpWorkspaceHost } from '../../src/workspaces/http-host';
import { Server, endpoint, snapshot } from '../fixture';
import { cfg3Source, cfg3Effective } from '../cfg3-data';
import { agentMetrics } from '../agent-statistics-fixture';
import '../../src/components/ui/coss.css';
import '../../src/presentation/theme/base.css';
import '../../src/presentation/theme/typography.css';
import '../../src/presentation/theme/scrollbar.css';
import '../../src/presentation/theme/shiki.css';
import '../../src/presentation/theme/reset.css';
import '../../src/app/console.css';
const server = new Server(), http = new HttpWorkspaceHost('/product-host/workbench-fixture');
server.handlers.set('workflow/list', request => {
  if (request.method !== 'workflow/list') throw Error('Expected Workflow library read');
  return { type: 'workflow_library', library: { target: request.params.target, directory: '/workflows', absent_revision: 'missing', diagnostic: null, files: [] } };
});
const catalog = await http.listWorkspaces();
server.workspaceHost.listWorkspaces = async () => ({ ...catalog, endpoint });
// The fixture socket uses its own endpoint; filesystem authorization still
// goes through the real Host's canonical registration and authority.
server.workspaceHost.classifyLocations = (cwds, _endpoint, _authority, signal) => http.classifyLocations(cwds, catalog.endpoint, catalog.authorityId, signal);
const sessionId = new URL(location.href).searchParams.get('session') ?? 'A';
if (!server.snapshots.has(sessionId)) server.snapshots.set(sessionId, snapshot(sessionId));
server.summaries.set(sessionId, { cwd: catalog.workspaces[0]!.displayPath });
server.workspaceHost.openWorkspacePreview = (_scope, call, signal) => http.openWorkspacePreview(catalog, call, signal);
server.workspaceHost.workbench = (_scope, call, signal) => http.workbench(catalog, call, signal);
server.workspaceHost.observeWorkspaceFile = (_scope, call, changed, signal) => http.observeWorkspaceFile(catalog, call, changed, signal);
if (new URL(location.href).searchParams.has('external-tool')) {
  const path = '/external/preview.py', args = { path, offset: 80 };
  const tool = nativeTool('tool-read', 'read', args, [{ type: 'text', text: 'result excerpt' }]);
  const message = { role: 'assistant' as const, id: tool.message_id!, content: [
    { type: 'tool_call' as const, name: tool.name, id: tool.call_id!, tool_id: tool.tool_id!, arguments: args },
  ] };
  const snapshot = server.snapshots.get('A')!;
  snapshot.messages = [message];
  snapshot.transcript = { entries: [{ cursor: '1', tool_calls: [tool], item: { type: 'message', message } }] };
  server.handlers.set('fs/readToolFile', request => {
    if (request.method !== 'fs/readToolFile' || request.params.path !== path || request.params.target.session_id !== 'A'
      || request.params.occurrence.locator.type !== 'by_message_id' || request.params.occurrence.locator.message_id !== message.id) throw Error('Unexpected tool file');
    const text = Array.from({ length: 180 }, (_, i) => '# From execution client ' + (i + 1)).join('\n');
    return { type: 'file_chunk', chunk: { offset: '0', dataBase64: btoa(text),
      metadata: { size: String(text.length), revision: 'v1', identity: 'preview', isFile: true, isDirectory: false, isSymlink: false } } };
  });
}
if (new URL(location.href).searchParams.has('file-links')) {
  const message = { role: 'assistant' as const, id: 'files', content: [{ type: 'text' as const, text: '[モルガン 解説](docs/モルガン_解説.md) · [Same file](./docs/モルガン_解説.md) · [Source line](lines.py#L80) · [Missing](missing.md)' }] };
  server.snapshots.get('A')!.messages = [message];
  const text = { text: message.content[0].text, truncated: false };
  const record = traceRecord(1, { kind: 'assistant', request: null, message_id: 'files', preview: text });
  const detail = requestDetail(1, { kind: 'assistant', request: null, messages: [{ role: 'assistant', message_id: 'files', source: 'runtime', blocks: [{ type: 'text', text }], truncated: false }] });
  const native = nativeTraceFixture(record, detail, checkpoint(server.snapshots.get('A')!).read_cut);
  server.snapshots.get('A')!.trace = { records: [record] };
  server.handlers.set('session/traceHistoryDetail', () => ({ type: 'session_trace_history_detail', conversation_id: native.page.read_cut.conversation_id, page: native.page }));
  server.handlers.set('session/tracePage', request => {
    if (request.method !== 'session/tracePage') throw Error('Unexpected page request');
    return { type: 'checkpoint_page', page: native.original.page(request.params.cut, request.params.domain, request.params.offset, () => true) };
  });
  server.handlers.set('session/traceContentRead', request => {
    if (request.method !== 'session/traceContentRead') throw Error('Unexpected content request');
    return { type: 'content_chunk', chunk: native.original.content(native.page.read_cut, request.params.content_ref, request.params.offset, () => true) };
  });
  server.snapshots.get('A')!.transcript = { entries: [{ cursor: '1', item: { type: 'message', message } }] };
}
if (new URL(location.href).searchParams.has('composer-layout')) {
  const workspace = catalog.workspaces[0]!;
  server.summaries.set('A', { cwd: workspace.location });
  server.workspaceHost.classifyLocations = async paths => paths.map(() => ({ authorized: true, workspaceId: workspace.id }));
  server.workspaceHost.configureWorkspace = async () => ({ kind: 'read', projection: { ...cfg3Source(), prospective_approval_mode: 'full_access', target: { kind: 'workspace', directory: workspace.location } } });
  server.handlers.set('session/settings', () => (settingsReceipt({ cwd: workspace.location },'0')));
  const saved = server.snapshots.get('A')!;
  const model = 'DeepSeek/deepseek-flash';
  saved.model = cfg3Effective().effective_model!;
  saved.model.configured = { model, profile: 'on' };
  saved.model.effective = { ...saved.model.effective!, model, profile: 'on' };
  saved.transcript.statistics = agentMetrics.statistics;
  saved.context = { compaction_count: 0, compaction_in_progress: false, occupancy: agentMetrics.occupancy };
  saved.transcript.entries = Array.from({ length: 20 }, (_, index) => ({ cursor: String(index + 1), item: { type: 'message' as const, message: { id: `saved-${index}`, role: index % 2 ? 'assistant' as const : 'user' as const, source: 'human' as const, content: [{ type: 'text' as const, text: `Saved message ${index}: ` + 'Previously saved conversation content. '.repeat(12) }] } } }));
  const capabilities = { inputModalities: ['text' as const], outputModalities: ['text' as const], jsonSchemaOutput: false };
  const models = [model, 'Short'].map(model => ({ model, protocol: 'openai_responses' as const, contextWindow: 8192, maxOutputTokens: 1024, credentialSource: { type: 'literal' as const }, declaredCapabilities: capabilities, effectiveCapabilities: capabilities, profiles: [{ id: 'on' }], defaultProfile: 'on' }));
  server.handlers.set('session/model', () => (domainReceipt('model',[saved.model!])));
  server.handlers.set('session/models', () => (domainReceipt('model_catalog.models',({ models }).models??[])));
  server.handlers.set('session/setModel', request => {
    if (request.method !== 'session/setModel') throw Error('Wrong method');
    saved.model = { ...saved.model!, configured: request.params.config, effective: { ...saved.model!.effective!, model: request.params.config.model, profile: request.params.config.profile } };
    return {type:'model_set',settings_revision:'1'};
  });
}
if (new URL(location.href).searchParams.has('draft')) {
  server.workspaceHost.resolveWorkspace = async id => ({ cwd: catalog.workspaces.find(workspace => workspace.id === id)!.displayPath });
  server.workspaceHost.configureWorkspace = async id => ({ kind: 'read', projection: { ...cfg3Source(), prospective_approval_mode: 'full_access', target: { kind: 'workspace', directory: catalog.workspaces.find(workspace => workspace.id === id)!.displayPath } } });
  await server.connect();
  localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint, openViews: [], route: { kind: 'new-conversation' } }));
} else {
  await server.attached(sessionId);
  localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint, openViews: [sessionId], route: { kind: 'session', sessionId } }));
}
createRoot(document.getElementById('root')!).render(<App client={server.client} workspaceHost={server.workspaceHost}/>);
