// Regressions for fields contributed by draft-2020-12 $ref siblings.
// These must be usable through the public union, not a handwritten DTO.
import type {MessageBlock, UserContentBlock, RuntimeClientSnapshot} from './v85.js';
import type {Model, CatalogModelView} from './v85.js';
const authoredOrder: Model['reasoning_profile_order'] = ['z-low', 'a-high'];
const catalogOrder: CatalogModelView['reasoningProfileOrder'] = authoredOrder;
const unconfiguredOrder: Model['reasoning_profile_order'] = undefined;
void catalogOrder; void unconfiguredOrder;
// @ts-expect-error Profile identities remain strings; no numeric ranking contract.
const numericOrder: Model['reasoning_profile_order'] = [1, 2];
void numericOrder;

const text = {type: 'text', text: 'Native content'} satisfies UserContentBlock;
const user = {role: 'user', id: 'user-1', content: [text], source: 'human'} satisfies MessageBlock;
const assistant = {role: 'assistant', id: 'assistant-1', content: [text]} satisfies MessageBlock;
const read = (message: MessageBlock): string => message.id;
read(user);
read(assistant);
// @ts-expect-error Canonical messages require their Rust-owned identity/content.
const incomplete: MessageBlock = {role: 'assistant'};
void incomplete;

// A numeric Rust default annotation must not narrow an exact string-domain ref.
const revision: RuntimeClientSnapshot['capabilities']['revision'] = '9007199254740993';
// @ts-expect-error Public exact revisions never become JSON numbers.
const numericRevision: RuntimeClientSnapshot['capabilities']['revision'] = 0;
void revision;
void numericRevision;

// Tool results carry native ownership independently of provider correlation.
const tool = {
  role: 'tool', id: 'result-B',
  occurrence: {assistant_message_id: 'assistant-B', block_index: 2},
  tool_call_id: 'call_1', tool_id: 'tool-bash',
  result: {status: {type: 'success'}, content: [], duration_ms: "0"},
} satisfies MessageBlock;
read(tool);
const {occurrence: nativeOwner, ...missingOwner} = tool;
// @ts-expect-error Provider call IDs alone cannot identify a canonical result owner.
const invalidTool: MessageBlock = missingOwner;
void nativeOwner;
void invalidTool;

// Native response projections and explicit cut side are the mandatory v85 contract.
import type {CompletedResponseView, Request1} from './v85.js';
const completed = {closing_locator:{type:'by_message_id',message_id:'destination-assistant'},deferred_fields:[],
  closing_message_id: 'destination-assistant',
  origin: {attempt_id_source:null,conversation_id: 'source-conversation', attempt_id: 'source-attempt', closing_message_id: 'source-assistant'},
  completed_at: '2026-09-19T00:00:00Z', surface_revision: '42',
  timing: {total_duration_ms: 19000, ttft_ms: 320, generation_ms: 1280, output_tokens_per_second: 15.625},
} satisfies CompletedResponseView;
void completed;
const after: Extract<Request1, {method: 'session/branch'}>['params']['side'] = 'after';
const before: Extract<Request1, {method: 'session/branch'}>['params']['side'] = 'before';
void after; void before;

// Job pages require exact source cuts/counts; abandonment is a typed failure.
import type { MethodResult, ErrorData } from './v85.js';

// Plugin inventory supplies the scope and revision for targeted selection edits.
const pluginSkillEdit = { kind: 'config', mutation: { unit: 'plugin_skill_selected', name: 'demo:check', selected: true } } satisfies Extract<Request1, { method: 'configuration/sourceWrite' }>['params']['mutation'];
const pluginToolEdit = { kind: 'config', mutation: { unit: 'plugin_tool_selection', id: 'plugin:demo:tools', edit: { kind: 'tool', raw_tool: 'measure', selected: false } } } satisfies Extract<Request1, { method: 'configuration/sourceWrite' }>['params']['mutation'];
const selectionMode: Extract<MethodResult, { type: 'plugins' }>['page']['skill_selection_mode'] = 'exact';
void pluginSkillEdit; void pluginToolEdit; void selectionMode;
const jobs = { type: 'checkpoint_page', page:{domain:'jobs',items:[],read_cut:{conversation_id:'conversation',revision:'0',through:'0',domain_revisions:{},collection_cuts:{}},cursor:'0',total:'0',collections:[],next_offset:null} } satisfies MethodResult;
// @ts-expect-error A bounded list cannot silently omit its discovery metadata.
const dishonestJobs: MethodResult = { type:'checkpoint_page',page:{domain:'jobs',items:[]} };
const failedJob = { kind: 'job_publication_abandoned', job_id: 'job-a' } satisfies ErrorData;
void jobs; void dishonestJobs; void failedJob;
// Creation intent already belongs to SessionPersistentState in mandatory v85.
// A display-only projected default must be expressible as no explicit override.
import type {SessionModelConfig} from './v85.js';
const initialModel = {model: 'provider/selected', profile: 'high'} satisfies SessionModelConfig;
const explicitCreate = {method: 'thread/start', params: {settings: {cwd: '/workspace', model: initialModel}}} satisfies Request1;
const nativeDefaultCreate = {method: 'thread/start', params: {settings: {cwd: '/workspace'}}} satisfies Request1;
void explicitCreate;
void nativeDefaultCreate;

// One canonical generation includes both mainline catalog invalidation and Jobs/Agents.
import type { Notification } from './v85.js';
const summaryOnly = { jsonrpc: '2.0', method: 'session/summaryInvalidated', params: { session_id: 'session', catalog_changed: false } } satisfies Notification;
const membershipChanged = { ...summaryOnly, params: { session_id: 'session', catalog_changed: true } } satisfies Notification;
// @ts-expect-error Membership scope cannot be inferred from an older missing-flag shape.
const missingCatalogScope: Notification = { jsonrpc: '2.0', method: 'session/summaryInvalidated', params: { session_id: 'session' } };
void summaryOnly; void membershipChanged; void missingCatalogScope;

// Absence is a native unavailable fact in the mandatory vocabulary, not a decoder fallback.
import type { TraceToolSummary } from './v85.js';
const boundedToolArguments: TraceToolSummary['arguments'] = { text: '{"command":"pwd"}', truncated: false };
const unavailableToolArguments: TraceToolSummary['arguments'] = null;
void boundedToolArguments; void unavailableToolArguments;

// Workspace files and immutable managed Artifact identities stay closed and distinct.
import type {SessionFileReference, FileReference} from './v85.js';
const delivered = {
  scope: {conversation_id: 'original-conversation', device: '1', inode: '123'},
  path: '报告 file.md', name: '报告 file.md', description: 'Report', mime_type: 'text/markdown',
} satisfies SessionFileReference;
// @ts-expect-error A Session-file reference cannot become an ArtifactId resource.
const managed: FileReference = delivered;
// @ts-expect-error Ordinary App Server clients have no file-read method.
const forbiddenFileRead: Request1['method'] = 'session/fileRead';
const readFailure = {kind: 'session_file_read', reason: 'unavailable'} satisfies ErrorData;
// @ts-expect-error File errors use a closed native reason vocabulary.
const ambiguousFailure: ErrorData = {kind: 'session_file_read', reason: 'whatever'};
void managed; void forbiddenFileRead; void readFailure; void ambiguousFailure;

// Compaction correlation remains the one native bounded string domain on v85.
import type {ManualCompactionRequestId} from './v85.js';
const compactionId: ManualCompactionRequestId = '550e8400-e29b-41d4-a716-446655440000';
const compactId: Extract<Request1, {method: 'context/compact'}>['params']['request_id'] = compactionId;
const projectedId: NonNullable<NonNullable<RuntimeClientSnapshot['context']>['manual_compaction']>['request_id'] = compactId;
// @ts-expect-error A transport number is not manual compaction correlation.
const numericCompactionId: ManualCompactionRequestId = 1;
void projectedId;
void numericCompactionId;

// Native Tool durations retain their entire u64 domain independently of JSON numbers.
const exactDuration: typeof tool.result.duration_ms = '18446744073709551615';
// @ts-expect-error A rounded numeric Tool duration is not the native wire quantity.
const roundedDuration: typeof tool.result.duration_ms = 18446744073709551615;
void exactDuration; void roundedDuration;

// A deferred audit retains the native-selected positive settlement head even
// when its original publication body is unavailable in the loaded page.
import type { RuntimeClientEvent, RuntimeClientPublicationSettlement } from './v85.js';
const auditBlocks: RuntimeClientPublicationSettlement['block_count'] = '18446744073709551615';
// @ts-expect-error Publication block counts must never be rounded JSON numbers.
const roundedAuditBlocks: RuntimeClientPublicationSettlement['block_count'] = 18446744073709551615;
const auditHead: Extract<RuntimeClientEvent,{type:'assistant_publication_deferred_settled'}>['settlement_head'] = [];
const traceHead: Extract<RuntimeClientEvent,{type:'read_domains_updated'}>['trace'] = {records:[],next_cursor:null};
void auditBlocks; void roundedAuditBlocks; void auditHead; void traceHead;

// Deferred display owners never become executable control identities.
const deferredObservedAttempt:import('./v85.js').RuntimeClientAttempt={attempt_id:null,attempt_id_source:{type:'journal',domain:'journal.1',field:{sequence:1,path:['attempt_id'],encoded_bytes:9000}},phase:{type:'incomplete'},turn:0,foreground:[],model:null,execution_settings:null};
// @ts-expect-error Native semantic IDs remain required, even when their display alias is deferred.
const requiredNativeAttemptId:import('./v85.js').AttemptId=deferredObservedAttempt.attempt_id;
void requiredNativeAttemptId;

// Incomplete candidate contracts remain typed facts, not successful programs.
const incompleteWorkflowOutput: import('./v85.js').WorkflowOutputDeclaration = {
  producer: { block: [], node: 'unfinished' }, schema: null,
  diagnostic: 'The output contract is not yet established',
};
void incompleteWorkflowOutput;

// A bounded Trace reply acknowledges input positions independently of matches.
const repairedTrace = {type:'trace',refreshed:1,page:{records:[],next_cursor:null,
 read_cut:{conversation_id:'original',revision:'1',through:'1',domain_revisions:{},collection_cuts:{}}}} satisfies MethodResult;
// @ts-expect-error Missing anchors cannot make prefix progress implicit.
const missingTraceProgress:MethodResult={type:'trace',page:repairedTrace.page};
void repairedTrace;void missingTraceProgress;

// Optional max_resident_runtimes defaults to unset/uncapped while allowing explicit bounded limits.
import type { AppServerPolicy } from './v85.js';
const uncappedPolicy: AppServerPolicy = {};
const explicitNullPolicy: AppServerPolicy = { max_resident_runtimes: null };
const boundedPolicy: AppServerPolicy = { max_resident_runtimes: 8 };
void uncappedPolicy; void explicitNullPolicy; void boundedPolicy;
