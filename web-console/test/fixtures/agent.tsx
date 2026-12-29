import { agentMetrics } from '../agent-statistics-fixture';
import { domainReceipt } from '../fixture';
import { boundedSettings } from "../fixture";
// Deterministic native protocol fixture, never part of the production entry.
import { useState } from 'react';
import { AgentComposer } from '../../src/app/agent/AgentComposer';
import { composerPreferences } from '../../src/app/composer/preferences';
import { createRoot } from 'react-dom/client';
import { RpcFailure } from '../../src/client/errors';
import { App } from '../../src/app/App';
import { Server, interaction, snapshot, projectionHead, endpoint } from '../fixture';
import { deferredReplyFixture } from './deferred-reply';
import { turnDeliveriesFixture } from './turn-deliveries';
import { workspaceChangesFixture } from './workspace-changes';
import { workflowCatalogFixture } from './workflow-catalog';
import { chatFlowFixture } from './chat-flow';
import { workflowRunsFixture } from './workflow-runs';
import { chatSpacingFixture } from './chat-spacing';
import { workflowReviewHistoryFixture } from './workflow-review-history';
import { questionHistoryFixture } from './question-history';
import type { CatalogModelView, SourceSettings, SessionModelView, TurnProcessView } from '../../../protocol/app-server/v107';
import '../../src/components/ui/coss.css';
import '../../src/presentation/theme/base.css';
import '../../src/presentation/theme/typography.css';
import '../../src/presentation/theme/scrollbar.css';
import '../../src/presentation/theme/shiki.css';
import '../../src/presentation/theme/reset.css';
import '../../src/app/console.css';
const mode = new URLSearchParams(location.search).get('mode') ?? 'settled';
const server = new Server();
if (mode === 'desktop') {
  const desktop = { catalogs: [] as boolean[], launches: [] as unknown[], unavailable: false, failure: false, requests: () => server.requests.map(row => row.request.method) };
  server.workspaceHost.desktopCatalog = async (_scope, refresh = false) => { desktop.catalogs.push(refresh); return desktop.unavailable ? { available: false, reason: 'headless' } : { available: true, applications: [{ id: 'files', label: 'File manager' }, { id: 'code', label: 'Visual Studio Code' }] }; };
  server.workspaceHost.openWorkspace = async (scope, target, application) => {
    desktop.launches.push({ scope, target, application });
    if (desktop.failure) throw new Error('Desktop adapter refused the launch');
    return { status: 'spawned' };
  };
  Object.assign(window, { desktop });
}

server.handlers.set('session/effectiveConfiguration', () => { throw new RpcFailure({ code: -32000, message: 'Appearance fixture' }); });
const capabilities = { inputModalities: ['text' as const], outputModalities: ['text' as const], jsonSchemaOutput: false };
const invocation = { model: 'native/coder', protocol: 'openai_responses' as const, contextWindow: 128000, modelMaxOutputTokens: 8192, maxOutputTokens: 8192, profile: 'deliberate', capabilities, declaredCapabilities: capabilities };
const model: SessionModelView = { configured: { model: 'native/coder' }, effective: invocation, auxiliary: { mode: 'session', effective: invocation } };
const catalog: CatalogModelView[] = [{ model: 'native/coder', protocol: 'openai_responses', contextWindow: 128000, maxOutputTokens: 8192, declaredCapabilities: capabilities, effectiveCapabilities: capabilities, profiles: [{ id: 'deliberate' }, { id: 'brief' }], defaultProfile: 'deliberate', credentialSource: { type: 'literal' } }];
const source: SourceSettings = { prospective_approval_mode: 'full_access', absent_resource_revision: 'absent', resource_revisions: {}, target: { kind: 'user' }, provenance: {}, process_policy_impacts: {}, user: { path: '/home/rustx.toml', revision: 'user', authored: {} }, workspace: { path: '/workspace/A/rustx.toml', revision: 'workspace', authored: {} }, user_resource_root: '/home/.agents', workspace_resource_root: '/workspace/A/.agents', runtime_root: '/runtime', user_mcp: { path: '/home/.agents/mcp.toml', revision: 'missing' }, workspace_mcp: { path: '/workspace/A/.agents/mcp.toml', revision: 'missing' }, agents: [], builtin_agents: [], repair_sequence: '0' };
server.handlers.set('session/model', () => (domainReceipt('model',[model])));
server.handlers.set('session/models', () => (domainReceipt('model_catalog.models',({ models: catalog }).models??[])));
server.handlers.set('configuration/sourcesRead', () => ({ type: 'source_settings', projection:boundedSettings(source), session_revision: '1' }));
const s = snapshot(); s.model = model;
s.messages = [
 { role: 'user', id: 'user-1', source: 'human', content: [{ type: 'text', text: 'Inspect the native runtime boundary and summarize the change.' }, { type: 'uploaded_file', batch_id: 'batch-1', name: 'runtime-notes.md' }] },
 { role: 'assistant', id: 'answer-1', content: [{ type: 'reasoning', text: 'I will inspect the runtime owner before changing its presentation.' }, { type: 'text', text: '## Native authority, clear presentation\n\nThe Agent view reads the canonical conversation and the runtime’s current projection.\n\n```rust\nlet snapshot = runtime.snapshot();\n```\n\n- History stays ordered by the native transcript.\n- Tool outcomes come from the runtime.\n- Pending interactions survive reconnect.' }] },
];
s.transcript.entries = s.messages.map((message, i) => ({ cursor: String(i + 1), item: { type: 'message', message } }));
if (mode === 'settled') {
 s.transcript.entries[1].completed_response = {closing_locator:{type:'by_message_id',message_id:'answer-1'},deferred_fields:[],retry_locator:{type:'by_message_id',message_id:'user-1'}, closing_message_id: 'answer-1', origin: {attempt_id_source:null, conversation_id: 'origin-conversation', closing_message_id: 'answer-1', attempt_id: 'attempt-1' }, surface_revision: '2', retry_message_id: 'user-1', completed_at: '2026-09-18T11:59:00Z', usage: { input_tokens: "15000", output_tokens: "800", total_tokens: "15800", details: { cached_input_tokens: "12000" } }, models: ['native/coder'] };
 s.transcript.statistics = { turns: '12', steps: '34', completed_responses: '1', model_requests: '2', requests_with_usage: '2', reported_usage: s.transcript.entries[1].completed_response!.usage,
   timing: { model_ms: 20500, tool_ms: 9652000, mean_ttft_ms: 3100, output_tokens_per_second: 49 } };
 s.context = { compaction_count: 0, compaction_in_progress: false, occupancy: { estimated: false, model_deferred:false, model_source:null, input_tokens: "15000", context_window_tokens: "128000", model: 'native/coder', breakdown: { system_tokens: "1900", tool_tokens: "6000", message_tokens: "7100" } } };
}
if (mode !== 'settled' && mode !== 'composer') s.attempt = { attempt_id: 'attempt-1', phase: { type: 'running' }, turn: 1, execution_settings: { resource_revision: '1', approval_mode: 'plan' } };
if (mode === 'mermaid') {
 const answer = s.messages[1];
 if (answer.role === 'assistant') answer.content = [{ type: 'text', text: [
   '```Mermaid', 'flowchart LR', '  A[开始] --> B[Finish]', '```', '',
   '```mermaid', 'unknownDiagram', '  A --> B', '```',
 ].join('\n') }];
 s.attempt!.in_flight = { message_id: 'streaming-1', blocks: [
   { type: 'text', block_index: 0, text: '```mermaid\nflowchart TD\n  X --> Y' },
 ] };
}
if (mode === 'mermaid-a2ui') {
 s.messages.pop();
 s.transcript.entries.pop();
 const fence = '```mermaid\nflowchart LR\n  Start --> Done\n```';
 const draft = fence + '\n\n<a2ui>\nroot = Text("Delivery ready")';
 const id = 'mermaid-answer';
 s.attempt!.in_flight = { message_id: id, blocks: [{ type: 'text', block_index: 0, text: fence }] };
 window.mermaidFixture = {
  async startDraft() {
   const next = structuredClone(s);
   next.attempt!.in_flight = { message_id: id, blocks: [{ type: 'text', block_index: 0, text: draft }] };
   await server.update('A', next);
  },
  async settle() {
   const next = structuredClone(s);
   next.attempt = null;
   const message = { role: 'assistant' as const, id, content: [{ type: 'text' as const, text: draft + '\n</a2ui>' }] };
   next.messages.push(message);
   next.transcript.entries!.push({ cursor: '2', item: { type: 'message', message } });
   await server.update('A', next);
  },
 };
}
if (mode === 'streaming') {
 s.messages.pop(); s.transcript.entries.pop();
 s.attempt!.in_flight = { message_id: 'streaming-1', blocks: [{ type: 'reasoning', block_index: 0, text: 'Checking the native Tool lifecycle…\nThe canonical ledger owns committed output.' }, { type: 'text', block_index: 1, text: 'The browser renders a replaceable projection. It does not reconstruct execution from events.' }] };
}
if (mode === 'tools' || mode === 'error') {
 const calls = [{ id: 'read-1', tool_id: 'tool-read', name: 'read', arguments: { path: 'src/runtime_client/snapshot.rs' } }, { id: 'bash-1', tool_id: 'tool-bash', name: 'bash', arguments: { description: 'Run native boundary tests', command: 'cargo test --lib' } }, { id: 'edit-1', tool_id: 'tool-edit', name: 'edit', arguments: { path: 'src/main.rs', edits: [{ oldText: 'legacy_view()', newText: 'native_projection()' }] } }];
 s.messages[1] = { role: 'assistant', id: 'calls-1', content: [{ type: 'reasoning', text: 'Inspect the projection, then validate the native contract.' }, ...calls.map(call => ({ type: 'tool_call' as const, ...call }))] };
 s.transcript.entries[1] = { cursor: '2', item: { type: 'message', message: s.messages[1] }, tool_calls: calls.map((call, index) => ({committed_result_deferred:false,occurrence:{locator:{type:'by_message_id' as const,message_id:'calls-1'},block_index:index + 1},assembly_complete:true, message_id: 'calls-1', block_index: index + 1, call_id: call.id, tool_id: call.tool_id, name: call.name, state: index === 1 && mode === 'tools' ? { type: 'running', arguments: JSON.stringify(call.arguments) } : { type: 'settled', arguments: JSON.stringify(call.arguments), result: { status: index === 1 ? { type: 'failed', error: 'Native test failure: assertion failed' } : { type: 'success' }, duration_ms: '12', content: [{ type: 'text', text: index === 0 ? 'pub struct RuntimeClientSnapshot {\n    pub conversation_id: ConversationId,\n}' : index === 2 ? 'Replaced one occurrence.' : 'test native_boundary ... FAILED' }] } } })) };
}
if (mode === 'approval') s.pending_interactions = [interaction('approval')];
if (mode === 'questionnaire') {
 const pending = interaction('questionnaire');
 if (pending.body!.kind.type === 'questionnaire') pending.body!.kind.questionnaire.questions.push({ header: 'Coverage', question: 'Which checks should be included?', answer: { type: 'multi_choice', min_selected: 1, max_selected: 2, allow_custom: true, options: [{ label: 'Native contracts', description: 'Verify runtime authority.' }, { label: 'Browser references', description: 'Verify the pinned presentation.' }] } });
 s.pending_interactions = [pending];
 // The pending call's own transcript row reports the wait, never the questions.
 const ask = { id: 'call-ask', tool_id: 'tool-ask-user', name: 'ask_user_question', arguments: { questions: [{ id: 'direction', header: 'Direction', question: 'Which direction?', options: [] }, { id: 'coverage', header: 'Coverage', question: 'Which checks should be included?', options: [] }] } };
 const answer = s.messages[1];
 if (answer.role === 'assistant') answer.content.push({ type: 'tool_call', ...ask });
 s.transcript.entries[1] = { cursor: '2', item: { type: 'message', message: s.messages[1] }, tool_calls: [{committed_result_deferred:false,occurrence:{locator:{type:'by_message_id' as const,message_id:'answer-1'},block_index:2},assembly_complete:true, message_id: 'answer-1', block_index: 2, call_id: ask.id, tool_id: ask.tool_id, name: ask.name, state: { type: 'running', arguments: JSON.stringify(ask.arguments) } }] };
}
if (mode === 'compaction') {
 s.attempt = null;
 s.context = { compaction_count: 1, compaction_in_progress: false, projection_head: projectionHead('## 已完成的工作\n\n保留 fork 前的历史预览，并整理上下文摘要的显示。\n\n- 历史仍由原生会话数据提供\n- Continue with the original conversation context.') };
 const records = [s.context.projection_head!];
 server.handlers.set('session/projections', () => ({ type: 'projections', page: { records, next_activation: null } }));
 let turn = 1;
 window.compactionFixture = {
  async reply() {
   const next = structuredClone(server.snapshots.get('A')!);
   turn++;
   const prompt = { role: 'user' as const, source: 'human' as const, id: `prompt-${turn}`, content: [{ type: 'text' as const, text: `Continue after checkpoint ${turn - 1}` }] };
   const answer = { role: 'assistant' as const, id: `reply-${turn}`, content: [{ type: 'text' as const, text: `New reply ${turn}` }] };
   next.messages.push(prompt, answer);
   next.transcript.entries!.push(...[prompt, answer].map((message, index) => ({ cursor: String((turn - 1) * 2 + index + 1), item: { type: 'message' as const, message } })));
   await server.update('A', next);
  },
  async compact() {
   const next = structuredClone(server.snapshots.get('A')!);
   const head = { ...projectionHead('Second preserved summary.'), checkpoint_id: 'checkpoint-2', activation_id: '2', transcript_anchor: next.transcript.entries!.at(-1)!.cursor };
   records.push(head);
   next.context = { ...next.context!, compaction_count: 2, projection_head: head };
   await server.update('A', next);
  },
 };
}
if (mode === 'fork') {
 s.attempt = null;
 s.transcript.inherited_through = '2';
 const prompt = { role: 'user' as const, id: 'fork-user', source: 'human' as const, content: [{ type: 'text' as const, text: 'Continue from this fork boundary.' }] };
 s.messages.push(prompt); s.transcript.entries.push({ cursor: '3', item: { type: 'message', message: prompt } });
 server.snapshots.set('B', snapshot('B'));
 server.summaries.set('B', { name: '原始会话：探索历史分叉与上下文压缩的交互设计' });
 server.handlers.set('session/read', () => ({ type: 'session', session: { id: 'A', active_node: 'node-A', active_conversation_id: 'conversation-A', node_count: 1, created_at: '2026-10-07T00:00:00Z', updated_at: '2026-10-07T00:00:00Z' } }));
 server.handlers.set('session/node', () => ({ type: 'node', node: { ordinal: '1', id: 'node-A', conversation_id: 'conversation-A', origin: { type: 'fork', source_session: 'B', source_node: 'node-B', source_surface_revision: '2', source_message: 'answer-1', side: 'after' } } }));
}
if (mode === 'retry-active' || mode === 'retry-settled') {
 const running = mode === 'retry-active';
 const step = { conversation_id: s.conversation_id, attempt_id: 'attempt-a', step_id: 'step-1' };
 const draft = { role: 'assistant' as const, id: 'aborted-answer', aborted: true, content: [{ type: 'text' as const, text: 'Partial answer before the idle timeout.' }] };
 const recovered = { role: 'assistant' as const, id: 'attempt-a-agent-step-1-retry-1', content: [{ type: 'text' as const, text: 'Recovered after timeout.' }] };
 const turn: TurnProcessView = {
  conversation_id: step.conversation_id, attempt_id: step.attempt_id, control_cursor: '1',
  outcome: running ? 'running' : 'completed', message_count: running ? 2 : 3, tool_call_count: 0,
  final_message_id: running ? null : recovered.id, final_message_id_deferred: false,
  final_message_locator: running ? null : { type: 'by_message_id', message_id: recovered.id },
 };
 s.messages = [s.messages[0], draft, ...(running ? [] : [recovered])];
 s.transcript.entries = s.messages.map((message, i) => ({ cursor: String(i + 1), item: { type: 'message', message }, turn_process: turn }));
 s.transcript.model_recovery = {
  drafts: [{ cursor: '2', step, request_id: 'request:9:attempt-a:6:step-1:0', provenance: 'superseded' }],
  chains: [{ step, entries: [{
   failed_request_id: 'request:9:attempt-a:6:step-1:0', failure_kind: 'timeout', failure_message: 'model request exceeded its stream-idle deadline',
   scheduled_at: '2026-09-18T11:59:00Z', scheduled_sequence: '1', retry_delay_ms: '2000', retry_index: 1, retry_max: 3,
   recovery: 'transient_backoff', state: running ? 'started' : 'closed', started_request_id: 'request:9:attempt-a:6:step-1:1',
  }] }],
 };
 // The outline describes the transcript's cut, as the native owner does; the
 // empty default would claim the running Turn is missing and re-read forever.
 const total = String(s.transcript.entries.length);
 server.handlers.set('session/turns', () => ({ type: 'conversation_turns', page: {
  cut: { conversation_id: step.conversation_id, through: total, journal: total, transcript: total, mutation_revision: '0', ledger_through: total, surface_revision: '1', transcript_total: total, pending_through: '0', pending_total: '0' },
  total: '1', offset: 0, turns: [{ id: { conversation_id: step.conversation_id, attempt_id: step.attempt_id, attempt_id_source: null }, ordinal: 1, cursor: '1', prompt: '', response: running ? '' : 'Recovered after timeout.' }],
 } }));
 s.attempt = running
  ? { attempt_id: step.attempt_id, phase: { type: 'running' }, turn: 1, in_flight: { message_id: recovered.id, blocks: [] }, execution_settings: { resource_revision: '1', approval_mode: 'plan' } }
  : { attempt_id: step.attempt_id, phase: { type: 'settled', outcome: { type: 'completed', finish_reason: { type: 'stop' } } }, turn: 1 };
}
if (mode === 'deferred-reply') deferredReplyFixture(server, s);
if (mode === 'turn-deliveries') turnDeliveriesFixture(server, s);
if (mode === 'workspace-changes') workspaceChangesFixture(server, s);
if (mode === 'workflow-catalog') workflowCatalogFixture(server, s);
if (mode === 'chat-flow') chatFlowFixture(server, s);
if (mode === 'chat-spacing') chatSpacingFixture(server, s, new URLSearchParams(location.search).get('case'));
if (mode === 'review-history') workflowReviewHistoryFixture(server, s);
if (mode === 'question-history') questionHistoryFixture(server, s);
if (mode === 'composer' && new URLSearchParams(location.search).has('workflow-runs')) workflowRunsFixture(server, s);
server.snapshots.set('A', s);
await server.attached('A');
localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint, openViews: ['A'], route: { kind: 'session', sessionId: 'A' } }));
createRoot(document.getElementById('root')!).render(mode === 'restored' ? <RestoredComposerFixture /> : <App client={server.client} workspaceHost={server.workspaceHost}/>);

// Browser-only controls for deterministic composer projection/transport tests.
// No fixture code enters the production bundle.
if (mode === 'composer') {
  let uploadStart = 0;
    window.composerFixture = {
    holdUploads: () => { uploadStart = server.requests.length; server.held.add('session/uploadStatus'); },
    settleUploads: state => {
      server.held.delete('session/uploadStatus');
      if (state !== 'ready') for (const key of server.uploads.keys()) server.uploads.set(key, { state });
      for (const { request, socket } of server.requests.slice(uploadStart)) if (request.method === 'session/uploadStatus') server.reply(request, socket);
    },
    uploads: () => server.requests.filter(row => row.request.method === 'session/uploadPrepare').length,
    running: async value => { const next = structuredClone(server.snapshots.get('A')!); next.attempt = value ? { attempt_id: 'attempt-A', phase: { type: 'running' }, turn: 1, execution_settings: { resource_revision: '1', approval_mode: 'plan' } } : null; await server.update('A', next); },
    metrics: async value => {
      const next = structuredClone(server.snapshots.get('A')!);
      next.transcript.statistics = value === 'full' ? agentMetrics.statistics : null;
      next.context = { compaction_count: 0, compaction_in_progress: false, occupancy: value === 'empty' ? null : agentMetrics.occupancy };
      await server.update('A', next);
    },
    docks: async value => {
      const next = structuredClone(server.snapshots.get('A')!);
      next.todos = value ? { todos: [{ content: 'Review the composer', status: 'in_progress' }], counts: { pending: 0, inProgress: 1, completed: 0 } } : null;
      next.goal = value ? { current: { objective_deferred: false, blocked_reason_deferred: false, last_round_message_id_deferred: false, fields: [], reference: { id: 'goal', revision: '1' }, objective: 'Restore the compact input contract', phase: 'paused', activation: 'disarmed', autonomous_round_budget: 4, autonomous_rounds_consumed: 1, origin: { kind: 'runtime_control' } } } : null;
      const followups: NonNullable<typeof next.inbound.followups> = value ? [{ sequence: '1', revision: '0', message: { id: 'queued', source: 'human', kind: 'queued_message', content: [{ type: 'text', text: 'Verify the native queue controls' }] } }] : [];
      next.inbound = { pending: followups, followups, followup_total: String(followups.length) };
      await server.update('A', next);
    },
    holdCancellation: () => { server.held.add('turn/interrupt'); },
    holdSubmission: () => { server.held.add('turn/start'); server.held.add('inbound/queue'); server.held.add('turn/steer'); },
    acknowledgeSubmission: () => {
      const row = server.requests.filter(({ request }) => request.method === 'turn/start' || request.method === 'inbound/queue' || request.method === 'turn/steer').at(-1);
      if (!row) throw new Error('No submission requested');
      server.held.delete('turn/start'); server.held.delete('inbound/queue'); server.held.delete('turn/steer'); server.reply(row.request, row.socket);
    },
    // Stands in for the General Settings row, which owns this preference.
    busyEnter: value => composerPreferences().setBusyEnter(value),
    cancellations: () => server.requests.flatMap(row => row.request.method === 'turn/interrupt' ? [row.request.params.target] : []),
    acknowledgeCancellation: async () => {
      const request = server.requests.find(row => row.request.method === 'turn/interrupt')?.request;
      if (!request) throw new Error('No cancellation requested');
      server.reply(request);
      const next = structuredClone(server.snapshots.get('A')!);
      next.attempt!.phase = { type: 'settled', outcome: { type: 'cancelled', reason: 'user_requested' } };
      server.snapshots.set('A', next); await server.client.refresh('A');
    },
    submissions: () => server.requests.flatMap(row => row.request.method === 'turn/start' || row.request.method === 'inbound/queue' || row.request.method === 'turn/steer' ? [row.request.method] : []),
  };
}
declare global {
 interface Window { mermaidFixture: { startDraft(): Promise<void>; settle(): Promise<void> } }
 interface Window { compactionFixture: { reply(): Promise<void>; compact(): Promise<void> } }
  interface Window { composerFixture: { holdUploads(): void; settleUploads(state: 'ready' | 'failed' | 'unresolved'): void; uploads(): number; running(value: boolean): Promise<void>; metrics(value: 'empty' | 'context' | 'full'): Promise<void>; docks(value: boolean): Promise<void>; holdCancellation(): void; holdSubmission(): void; acknowledgeSubmission(): void; busyEnter(value: 'queue' | 'steer'): void; cancellations(): import('../../../protocol/app-server/v107').AttachmentTarget[]; acknowledgeCancellation(): Promise<void>; submissions(): string[] } }
}

function RestoredComposerFixture() {
  const [session, setSession] = useState('A');
  const text = session === 'A' ? Array.from({ length: 40 }, (_, i) => `Restored line ${i}`).join('\n') : 'Other Session draft';
  return <><button onClick={() => setSession(value => value === 'A' ? 'B' : 'A')}>Switch Session</button>
    <AgentComposer key={session} disabled={false} busy={false} active={false} initialContent={[{ type: 'text', text }]}
      onSend={async () => false} onUpload={async () => []} onCancel={() => {}} /></>;
}
