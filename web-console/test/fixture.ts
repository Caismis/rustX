import { streamRef } from '../../protocol/app-server/test-support/stream';
import {emptyHostCatalog} from '../../protocol/app-server/testing';
import {credentialSubprotocol} from '../../protocol/app-server/auth';
import { selectedRevision, revisionSelector } from '../src/app/settings/projection';
import type { ProductHostWorkspaces } from '../shared/workspaces/host';
import type { TraceDetail } from '../../protocol/app-server/v110';
import type { AttachmentTarget, MethodResult, Notification, Request, Response, RoutedInteraction, ViewSnapshot, SessionSummary, ServerCapabilities, ClientReply, ServerMessage } from '../../protocol/app-server/v110';
import { fixtures } from '../../protocol/app-server/test-support/fixtures';
import { cfg3Source } from './cfg3-data';
import { AppServerClient } from '../src/client/app-server';
import type { Socket } from '../src/client/contracts';
import { RpcFailure } from '../src/client/errors';
import { sameTarget } from '../../protocol/app-server/attachment-identity';

export const TOKEN = 'fixture-transport-token-'.padEnd(43, 'x');
export const endpoint = 'ws://127.0.0.1:8080/';
/** These finite fixtures resolve every supplied lifecycle interest or fail. */
export function traceRefreshed(request:Request):number {
 if(request.method!=='session/trace'&&request.method!=='agent/trace')throw new Error('Not a Trace request');
 return request.params.records?.length??0;
}
const rustHello = fixtures.find(message => 'result' in message && message.result?.type === 'initialized');
if (!rustHello || !('result' in rustHello) || rustHello.result?.type !== 'initialized') throw new Error('Missing Rust-serialized initialize fixture');
const protocolVersion = rustHello.result.protocol_version;
const emptyTraceLive = { revision: '1', first_output_ms: null, tool_result: null };
export const capabilities: ServerCapabilities = rustHello.result.capabilities;
export function snapshot(id = 'A'): ViewSnapshot {
  return {
    settings_evidence: 'live_session',
    conversation_id: `conversation-${id}`, shutting_down: false, effective_approval_mode: 'plan',
    workflows: { revision: '0', runs: [], omitted_runs: 0 }, messages: [], transcript: { entries: [] }, trace_updates: [], trace: { records: [] },
    message_descriptors:[], inbound: {}, capabilities: { revision: '0' }, pending_interactions: [],
  };
}
export function streamingText(value: ViewSnapshot, text: string, attempt_id='attempt', message_id='message'): ViewSnapshot {
  return {...value, attempt: {attempt_id,turn:0,phase:{type:'running'},in_flight:{
    message_id, request_id:'request', blocks:[{type:'text',block_index:0,text}],
  }}};
}

export function previewCheckpoint(value: ViewSnapshot, cursor: string) {
  const view = checkpoint(structuredClone(value), cursor);
  for (const binding of view.content) {
    const block = view.snapshot.attempt?.in_flight?.blocks?.[Number(binding.path[3])];
    if (!block || !('text' in block) || binding.content_ref.readable_end <= 256) continue;
    const bytes = new TextEncoder().encode(block.text).subarray(0, 256);
    block.text = new TextDecoder().decode(bytes, {stream:true});
    binding.deferred = true;
  }
  return view;
}

export function checkpoint(value: ViewSnapshot, cursor = '0'): import('../../protocol/app-server/v110').ViewCheckpoint {
  const attempt=value.attempt;
  const content:import('../../protocol/app-server/v110').ContentBinding[]=[];
  if(attempt?.in_flight&&attempt.attempt_id!=null)for(const [index,block] of (attempt.in_flight.blocks??[]).entries()){
    const text='text' in block?block.text:'arguments' in block?block.arguments:undefined;
    if(typeof text!=='string'||!text.length)continue;
    const field=block.type==='tool_call'?'arguments':'text';
    const content_ref=streamRef(value.conversation_id,attempt.attempt_id,attempt.in_flight.message_id,block.block_index,text,field==='arguments'?'raw_json_utf8':'utf8_text');
    content.push({path:['attempt','in_flight','blocks',String(index),field],content_ref,deferred:false});
  }
  const read_cut={conversation_id:value.conversation_id,through:cursor,domain_revisions:{},collection_cuts:{}};
  // A fresh materialized fixture head owns this cut, even when empty. A
  // supplied historical Trace cut explicitly models the retained-cache case.
  const observed=value.trace.read_cut==null?{...value,trace:{...value.trace,read_cut}}:value;
  return {snapshot:observed,cursor,read_cut,content,collections:[]};
}
export function boundedSettings(value:import('../../protocol/app-server/v110').SourceSettings):Extract<MethodResult,{type:'source_settings'}>['projection'] {
 return {target:value.target,revision:'fixture-native-source',inline:value,fields:[],collections:[]};
}
export function sourceReceipt(value: import('../../protocol/app-server/v110').SourceSettings, mutation?: import('../../protocol/app-server/v110').SourceMutation) {
  return {target:value.target,revision:selectedRevision(value, mutation ? revisionSelector(mutation) : {kind:'config'})};
}
export function interaction(type: 'approval' | 'questionnaire', id = 'A', interactionId = `interaction-${type}`): import('../../protocol/app-server/v110').ViewInteractionHeader {
  const routed:RoutedInteraction = { interaction: { conversation_id: `conversation-${id}`, interaction_id: interactionId }, source: { type: 'primary' },
    request: { id: interactionId, conversation_id: `conversation-${id}`, execution:{type:'attempt' as const,attempt_id:'attempt-A',turn:1},
      kind: type === 'approval' ? {
        type, invocation_id: { caller: 'agent', call_id: 'call-bash' }, tool_id: 'tool-bash', tool_name: 'bash',
        origin: 'builtin', mode: 'foreground', approval_mode: 'plan', arguments: { command: 'printf rustX' }, reason: 'Developer approval required',
      } : { type, invocation_id: { caller: 'agent', call_id: 'call-ask' }, requester: { tool_id: 'tool-ask-user', tool_name: 'ask_user_question', origin: 'builtin' },
        questionnaire: { questions: [{ header: 'Direction', question: 'Which direction?', answer: { type: 'single_choice', allow_custom: true, options: [
          { label: 'Keep native (Recommended)', description: 'Use rustX owners.' }, { label: 'Simplify', description: 'Reduce presentation.' },
        ] } }] },
      },
    },
  };
  return {workflow_node:null,workflow_node_deferred:false,workflow_node_path:null,source_offset:0,interaction:routed.interaction,source:routed.source,request_id:routed.request.id,conversation_id:routed.request.conversation_id,execution:routed.request.execution,kind:routed.request.kind.type,approval:null,body:routed.request,body_complete:true};
}
export function childConversation(page: ViewSnapshot['transcript'], agentId='agent-worker', activationId='activation-a', conversationId='conversation-worker'): Extract<MethodResult,{type:'agent_observe'}> {
 return {type:'agent_observe',observation:{type:'checkpoint',agent_id:agentId,conversation_id:conversationId,activation_id:activationId,source:'durable_only',cursor:null,checkpoint:{...checkpoint({...snapshot(),conversation_id:conversationId,transcript:page}),read_cut:{...checkpoint({...snapshot(),conversation_id:conversationId,transcript:page}).read_cut,activation_id:activationId}}}};
}
type SubscribedSeed=Omit<Extract<MethodResult,{type:'subscribed'}>,'target'|'registration_id'> & Partial<Pick<Extract<MethodResult,{type:'subscribed'}>,'target'|'registration_id'>>;
type ViewRecord = Extract<Notification,{method:'session/view'}>;
type DeltaRecord = Extract<Notification,{method:'session/delta'}>;
type FixtureNotification = Exclude<Notification,ViewRecord|DeltaRecord>
  | {jsonrpc:'2.0',method:'session/view',params:Omit<ViewRecord['params'],'registration_id'> & {registration_id?:string}}
  | {jsonrpc:'2.0',method:'session/delta',params:Omit<DeltaRecord['params'],'registration_id'> & {registration_id?:string}};
export function editorPage(locator:import('../../protocol/app-server/v110').EditorLocator,content:import('../../protocol/app-server/v110').UserInputBlock[],block_index:number,offset:number,max_bytes:number):Extract<MethodResult,{type:'editor_page'}> {
 const block=content[block_index],next_block=block_index+1<content.length?block_index+1:null;
 if(!block)return {type:'editor_page',page:{locator,block_index,next_block:null,chunk:null,upload:null}};
 if(block.type==='upload')return {type:'editor_page',page:{locator,block_index,next_block,chunk:null,upload:{session_id:block.session_id,batch_id:block.batch_id,name: block.name, token:block.token}}};
 const bytes=new TextEncoder().encode(block.text),end=Math.min(offset+max_bytes,bytes.length);
 if(offset>bytes.length)throw new Error('Invalid fixture editor range');
 const ref={conversation_id:'conv_01900000-0000-7000-8000-000000000002',source:{type:'canonical_message_block' as const,component:'payload' as const,locator:{type:'by_message_id' as const,message_id:`fixture-editor-${locator.node_id}`},block_index},representation:'utf8_text' as const,content_revision:1,readable_end:bytes.length};
 return {type:'editor_page',page:{locator,block_index,next_block,upload:null,chunk:{content_ref:ref,offset,data_base64:btoa(String.fromCharCode(...bytes.slice(offset,end))),end_offset:end,readable_end:bytes.length,next_offset:end<bytes.length?end:null,complete:end===bytes.length}}};
}
export class FakeSocket implements Socket {
  onopen: Socket['onopen'] = null;
  onmessage: Socket['onmessage'] = null;
  onclose: Socket['onclose'] = null;
  onerror: Socket['onerror'] = null;
  requests: Request[] = [];
  replies: ClientReply[] = [];
  onReply: ((reply:ClientReply)=>void)|undefined;
  closed = false;
  readyState = 0;
  constructor(private handle: (request: Request, socket: FakeSocket) => void, private releaseClaims: () => void,private registration:(target:AttachmentTarget)=>string|undefined,private installRegistration:(target:AttachmentTarget)=>string) {}
  send(raw: string) { const record = JSON.parse(raw); if (!('method' in record)) { this.replies.push(record); this.onReply?.(record); return; } const request = record as Request; this.requests.push(request); this.handle(request, this); }
  open() { this.readyState = 1; this.onopen?.(new Event('open')); }
  view(target: AttachmentTarget, view: ViewRecord['params']['view'], registration_id?: string) {
    this.deliver({jsonrpc:'2.0', method:'session/view', params:{target,view,registration_id}});
  }
  delta(target: AttachmentTarget, delta: DeltaRecord['params']['delta'], registration_id?: string) {
    this.deliver({jsonrpc:'2.0', method:'session/delta', params:{target,delta,registration_id}});
  }
  deliver(value: Response | FixtureNotification | ServerMessage) {
    if ('method' in value && value.method==='session/view') {
      const {target,view,registration_id} = value.params;
      value={jsonrpc:'2.0',method:'session/view',params:{target,view,registration_id:registration_id??this.registration(target)??'unregistered'}};
    } else if ('method' in value && value.method==='session/delta') {
      const {target,delta,registration_id} = value.params;
      value={jsonrpc:'2.0',method:'session/delta',params:{target,delta,registration_id:registration_id??this.registration(target)??'unregistered'}};
    }
    this.onmessage?.(new MessageEvent('message', { data: JSON.stringify(value) }));
  }
  success(request: Request, result: MethodResult|SubscribedSeed) {
    if(result.type==='subscribed' && request.method==='session/subscribe') result={...result,target:request.params.target,registration_id:result.registration_id??this.installRegistration(request.params.target)};
    this.deliver({ jsonrpc: '2.0', id: request.id, result:result as MethodResult });
  }
  close() { if (!this.closed) { this.readyState = 3; this.closed = true; this.releaseClaims(); this.onclose?.(new CloseEvent('close')); } }
}
export class Server {
  readonly workspaceHost: ProductHostWorkspaces = {
    listWorkspaces: async () => ({ authorityId: 'fixture-host', endpoint, workspaces: [
      { id: 'workspace-a', displayName: 'Workspace A', location: '/workspace', displayPath: '/workspace' },
      { id: 'workspace-b', displayName: 'Workspace B', location: '/workspace/B', displayPath: '/workspace/B' },
    ], workspaceManagement: true }),
    workspaceBrowseInfo: async () => ({
      environment_id: 'fixture', home: '/workspace', cwd: '/workspace', roots: ['/workspace'], capabilities: ['browse-directories'],
    }),
    listClientDirectory: async (_scope, path) => ({
      path, home: '/workspace', breadcrumbs: path === '/workspace' ? [path] : ['/workspace', path],
      entries: path === '/workspace' ? [{ name: 'B', hidden: false, symlink: false }] : [], identity: { device: '3', inode: '4' }, hidden_count: 0,
    }),
    registerClientWorkspace: async (_scope, path) => {
      if (path === '/workspace') return 'workspace-a';
      if (path === '/workspace/B') return 'workspace-b';
      throw new Error('Unknown fixture directory');
    },
    classifyLocations: async cwds => cwds.map(cwd => ['/workspace', '/workspace/A', '/workspace/B', '/workspace/child', '/workspace/created', '/workspace/fork-child'].includes(cwd) ? { authorized: true } : { authorized: false, reason: 'denied' }),
    resolveWorkspace: async () => { throw new Error('No test registration'); },
    renameWorkspace: async () => {}, selectWorkspace: async () => {}, reorderWorkspace: async () => {}, removeWorkspace: async () => {},
  };

  authorityId = 'fixture-app-server-authority';
  handlers = new Map<Request['method'], (request: Request) => MethodResult>();
  sockets: FakeSocket[] = [];
  dials: string[] = [];
  snapshots = new Map<string, ViewSnapshot>([['A', snapshot('A')], ['B', snapshot('B')]]);
  /** Explicit native catalog metadata; tests never derive preview in the browser. */
  summaries = new Map<string, Partial<SessionSummary>>();
  nodeSnapshots = new Map<string, ViewSnapshot>();
  cursor = 0n;
  private checkpointSources=new Map<string,{cursor:string;value:string}>();
  private attachmentSequence = 0;
  private registrationSequence = 0;
  readonly registrations = new Map<string,string>();
  private readonly editors=new Map<string,import("../../protocol/app-server/v110").UserInputBlock[]>();
  editor(session:{id:string,active_node:string,[key:string]:unknown},content:import("../../protocol/app-server/v110").UserInputBlock[]|null|undefined):import("../../protocol/app-server/v110").EditorLocator|null {
    if(content==null)return null;
    const locator={session_id:session.id,node_id:session.active_node,source_session:"A",source_node:"node-A",source_surface_revision:"1"};
    this.editors.set(JSON.stringify(locator),structuredClone(content));return locator;
  }
  private completed = new Map<Request, Response>();
  private inputAcceptances=new Map<string,{message_id:string;inbound_sequence:string}>();
  private reservations = new WeakMap<FakeSocket, Set<string>>();
  loaded = new Set<string>();
  idleHistory = new Set<string>();
  residentConversations = new Map<string, string>();
  coldLoads = new Map<string, number>();
  maxClaims = 0;
  private targets = new WeakMap<FakeSocket, Map<string, AttachmentTarget>>();
  held = new Set<Request['method']>();
  heldThread?: string;
  requests: { request: Request; socket: FakeSocket }[] = [];
  private waiters: { method: Request['method']; count: number; resolve: (request: Request) => void }[] = [];
  version = protocolVersion;
  /** Record details this scenario staged, keyed by Trace record identity. */
  readonly traceDetails = new Map<string, TraceDetail>();
  // This finite protocol fixture does not implement Auxiliary APIs by default.
  // Auxiliary tests declare their feature explicitly; real Native admission is
  // covered by actual-process tests with the generated common capabilities.
  capabilities = { ...capabilities, delivery_access: false };
  socketFactory = (url: string, protocols: string[]) => {
    this.dials.push(url);
    if (protocols[0] !== 'rustx.app-server.v110' || protocols[1] !== credentialSubprotocol(TOKEN)) throw new Error('Wrong browser admission protocol');
    const socket = new FakeSocket((request, source) => this.receive(request, source), () => { this.targets.get(socket)?.clear(); this.reservations.get(socket)?.clear(); },target=>this.registrations.get(JSON.stringify(target)),target=>{const id=`registration-${++this.registrationSequence}`;this.registrations.set(JSON.stringify(target),id);return id;}); socket.onReply=reply=>{for(const wake of this.replyWaiters.splice(0))wake(); if(!this.holdCallbackReplies)queueMicrotask(()=>this.settleReply(reply,socket));}; this.sockets.push(socket);
    queueMicrotask(() => socket.open()); return socket;
  };
  carrierTransfers = 0;
  carrierEndpoints: (string | undefined)[] = [];
  client = new AppServerClient(this.socketFactory, 30_000, async (...args) => { this.carrierTransfers++; this.carrierEndpoints.push(args[3]); });
  constructor() { this.client.setSessionAdmission(async () => ({ current: () => true, validate: async () => true })); } // Protocol-only fixture; App installs real Host admission.
  get socket() { return this.sockets[this.sockets.length - 1]; }
  target(id: string, socket = this.socket): AttachmentTarget {
    return this.targets.get(socket)!.get(id)!;
  }
  claims(socket = this.socket) { return [...(this.targets.get(socket)?.values() ?? [])]; }
  async connect() { await this.client.connect(endpoint, TOKEN); }
  private initialWindows = 0;
  async attached(...ids: string[]) {
    await this.connect();
    for (const id of ids) await this.client.attach(id);
    this.initialWindows += this.windowRequests().length;
  }
  holdCallbackReplies=false;
  private callbackRequests=new Map<import('../../protocol/app-server/v110').AppServerRequestId,{sessionId:string;header:import('../../protocol/app-server/v110').ViewInteractionHeader;thread:string}>();
  private settleReply(reply:ClientReply,socket:FakeSocket) {
    const pending=this.callbackRequests.get(reply.id);if(!pending||socket.closed)return;
    this.callbackRequests.delete(reply.id);
    const state=this.snapshots.get(pending.sessionId);
    if(state)state.pending_interactions=state.pending_interactions?.filter(header=>header.interaction.interaction_id!==pending.header.interaction.interaction_id||header.interaction.conversation_id!==pending.header.interaction.conversation_id);
    for(const connection of this.sockets)if(!connection.closed&&this.targets.get(connection)?.get(pending.sessionId)?.conversation_id===pending.thread)connection.deliver({jsonrpc:'2.0',method:'serverRequest/resolved',params:{requestId:reply.id,threadId:pending.thread}});
  }
  private replyWaiters:Array<()=>void>=[];
  get replies() { return this.sockets.flatMap(socket=>socket.replies); }
  async waitForReply(count=1):Promise<ClientReply> {
    while(this.replies.length<count)await new Promise<void>(resolve=>this.replyWaiters.push(resolve));
    return this.replies[count-1]!;
  }
  windowRequests() {
    return this.requests.filter(row => row.request.method === 'session/history' && row.request.params.at.type !== 'latest').slice(this.initialWindows);
  }
  async waitForWindow(count = this.windowRequests().length + 1) {
    while (this.windowRequests().length < count) await this.waitFor('session/history');
    return this.windowRequests()[count - 1]!.request;
  }
  waitFor(method: Request['method'], count = this.requests.filter(item => item.request.method === method).length + 1): Promise<Request> {
    const existing = this.requests.filter(item => item.request.method === method)[count - 1];
    if (existing) return Promise.resolve(existing.request);
    return new Promise(resolve => this.waiters.push({ method, count, resolve }));
  }
  private threadSessions=new Map<string,string>();
  sessionForThread(threadId:string):string {
    const known=this.threadSessions.get(threadId);if(known)return known;
    for (const [id, value] of this.snapshots) {
      if (value.conversation_id === threadId || [...this.nodeSnapshots].some(([node, value])=>value.conversation_id===threadId && node===this.summary(id).active_node)) return id;
    }
    throw new RpcFailure({code:-32000,message:'Unknown Thread'});
  }
  private publishInteractions(id:string,socket:FakeSocket) {
    const target=this.targets.get(socket)?.get(id); if(!target)return;
    const source=[this.snapshots.get(id),...this.nodeSnapshots.values()].find(value=>value?.conversation_id===target.conversation_id);
    for(const header of source?.pending_interactions??[]) { const callbackId=`callback:${header.interaction.conversation_id}:${header.interaction.interaction_id}`; this.callbackRequests.set(callbackId,{sessionId:id,header,thread:target.conversation_id}); socket.deliver({jsonrpc:'2.0',id:callbackId,method:'item/interaction/request',params:{threadId:target.conversation_id,interaction:header}}); }
  }
  private receive(request: Request, socket: FakeSocket) {
    this.requests.push({ request, socket });
    if (request.method === 'thread/resume') {
      const reserved = this.reservations.get(socket) ?? new Set<string>();
      this.reservations.set(socket, reserved);
      const id = this.sessionForThread(request.params.threadId);
      const kind = this.targets.get(socket)?.has(id) || reserved.has(id) ? 'invalid_state'
        : this.claims(socket).length + reserved.size >= 32 ? 'invalid_state' : undefined;
      if (kind) this.completed.set(request, { jsonrpc: '2.0', id: request.id, error: { code: -32000, message: kind, data: { kind } } });
      else reserved.add(id);
    }
    this.waiters = this.waiters.filter(waiter => {
      const matching = this.requests.filter(item => item.request.method === waiter.method)[waiter.count - 1];
      if (!matching) return true;
      waiter.resolve(matching.request); return false;
    });
    if (this.held.has(request.method) || request.method === 'thread/resume' && this.heldThread === request.params.threadId) return;
    if (request.method === 'session/traceLive' && request.params.after === emptyTraceLive.revision && !this.handlers.has(request.method)) {
      // With no live inspection changes, native releases an unchanged poll at its deadline.
      setTimeout(() => { if (!socket.closed) this.reply(request, socket); }, 2_000);
    } else {
      queueMicrotask(() => this.reply(request, socket));
    }
  }
  reply(request: Request, socket = this.socket) {
    const reply=this.commit(request, socket);
    socket.deliver(reply);
    if(request.method!=='session/subscribe' || !('result' in reply) || reply.result.type!=='subscribed') return;
    const {target, after_cursor}=request.params;
    const source=[...this.snapshots.values(),...this.nodeSnapshots.values()].find(value=>value.conversation_id===target.conversation_id);
    const captured=this.checkpointSources.get(target.conversation_id);
    if (source && captured && captured.value!==JSON.stringify(source)) {
      if (captured.cursor===String(this.cursor)) this.cursor++;
      if (this.cursor>BigInt(after_cursor)) socket.view(target,checkpoint(source,String(this.cursor)),reply.result.registration_id);
    }
    this.publishInteractions(target.session_id,socket);
  }
  /** Commit native state separately from acknowledgement delivery. */
  commit(request: Request, socket = this.socket): Response {
    const completed = this.completed.get(request);
    if (completed) return completed;
    let response: Response;
    try { response = { jsonrpc: '2.0', id: request.id, result: this.execute(request, socket) }; }
    catch (error) {
      if (!(error instanceof RpcFailure)) throw error;
      if (request.method === 'thread/resume') this.reservations.get(socket)?.delete(this.sessionForThread(request.params.threadId));
      response = { jsonrpc: '2.0', id: request.id, error: error.error };
    }
    response = structuredClone(response);
    this.completed.set(request, response);
    return response;
  }
  private statusRevision=0n;
  readonly threadStatuses=new Map<string,import('../../protocol/app-server/v110').ThreadStatusEntry>();
  statusFor(id:string):import('../../protocol/app-server/v110').ThreadStatusEntry {
    const snapshot=this.nodeSnapshots.get(this.summaries.get(id)?.active_node??'')??this.snapshots.get(id)!;
    const threadId=snapshot.conversation_id,flags:import('../../protocol/app-server/v110').ThreadActiveFlag[]=[];
    if(snapshot.pending_interactions?.some(value=>value.kind==='approval'))flags.push('waitingOnApproval');
    if(snapshot.pending_interactions?.some(value=>value.kind==='questionnaire'||value.kind==='review'))flags.push('waitingOnUserInput');
    const status:import('../../protocol/app-server/v110').ThreadStatus=!this.loaded.has(id)?{type:'notLoaded'}:snapshot.durability_failure?{type:'systemError'}:flags.length||snapshot.attempt&&['admitted','running'].includes(snapshot.attempt.phase.type)||snapshot.context?.compaction_in_progress?{type:'active',activeFlags:flags}:{type:'idle'};
    const previous=this.threadStatuses.get(threadId);
    if(previous&&JSON.stringify(previous.status)===JSON.stringify(status))return previous;
    const entry={threadId,status,revision:String(++this.statusRevision),runtimeIncarnation:null};this.threadStatuses.set(threadId,entry);return entry;
  }
  summary(id: string): Extract<MethodResult,{type:'session_summary'}>['summary'] {
    if (!this.snapshots.has(id)) throw new RpcFailure({ code: -32000, message: 'Unknown Session', data: { kind: 'unknown_session', session_id: id } });
    return {thread_id:this.statusFor(id).threadId,thread_status:this.statusFor(id), ownership_generation: '1', id, cwd: `/workspace/${id}`, name: `Session ${id}`, updated_at: '2026-09-14T00:00:00Z', active_node: `node-${id}`, ...this.summaries.get(id) };
  }
  readonly uploads = new Map<string, Extract<MethodResult, { type: 'upload_status' }>['outcome']>();
  private execute(request: Request, socket: FakeSocket): MethodResult {
    const params = request.params;
    const id = request.method==='thread/resume' ? this.sessionForThread(request.params.threadId) : 'target' in params && 'session_id' in params.target ? params.target.session_id : 'session_id' in params ? params.session_id ?? 'A' : 'A';
    if (socket.closed || ('target' in params && 'attachment_id' in params.target && !sameTarget(this.targets.get(socket)?.get(id), params.target))) {
      throw new RpcFailure({ code: -32000, message: 'Stale attachment', data: { kind: 'stale_attachment' } });
    }
    if (request.method === 'session/uploadPrepare') {
      this.uploads.set(request.params.operation_id, { state: 'ready', files: request.params.files.map((file, index) => ({ receipt: { session_id: id, batch_id: request.params.operation_id, name: file.name, token: `file-${index}` }, file: { name: file.name, batch_id: request.params.operation_id }, path: `/workspace/${id}/${file.name}` })) });
      return { type: 'upload_prepared', transfer: { path: '/session-upload/' + 'a'.repeat(43), loopback_port: null, expires_in_seconds: 60 } };
    }
    if (request.method === 'session/uploadStatus' && !this.handlers.has(request.method)) return { type: 'upload_status', outcome: this.uploads.get(request.params.operation_id) ?? { state: 'absent' } };
    const handler = this.handlers.get(request.method);
    if (handler) {
      const response = handler(request);
      if (response.type === 'branch_accepted' && request.method === 'session/submitBranch') {
        this.targets.get(socket)?.delete(id);
        this.residentConversations.set(id, response.session.active_conversation_id);
        this.summaries.set(id, { ...this.summaries.get(id), active_node: response.session.active_node });
      }
      return response;
    }
    let result: MethodResult;
    switch (request.method) {
      case 'job/supervised': result = { type: 'supervised_jobs', jobs: [] }; break;
      case 'conversation/changes': result = { type:'workspace_changes',summary:null }; break;
      case 'conversation/changeDiff': result = { type:'workspace_change_diff',comparison:null }; break;
      case 'initialize': result = { type: 'initialized', authority_id: this.authorityId, protocol_version: this.version, capabilities: this.capabilities }; break;
      case 'thread/status/read': {
        result = { type: 'thread_statuses', data: request.params.threadIds.map(threadId => {
          const match = [...this.snapshots].find(([, state]) => state.conversation_id === threadId);
          return match ? this.summary(match[0]).thread_status ?? null : null;
        }) };
        break;
      }
      case 'thread/read': {
        const threadId=request.params.threadId;
        const sessionId=[...this.snapshots].find(([,state])=>state.conversation_id===threadId)?.[0]??id;
        const summary=this.summary(sessionId),entry=summary.thread_status!;
        result={type:'thread',thread:{id:threadId,sessionId,nodeId:summary.active_node,name:summary.name,archived:false,dynamicTools:emptyHostCatalog,status:entry.status,statusRevision:entry.revision,runtimeIncarnation:entry.runtimeIncarnation}};
        break;
      }
      case 'server/info': result = { type: 'server_info', capabilities: this.capabilities }; break;
      case 'tools/catalog': result = { type: 'workflow_tool_catalog', catalog: { sources: request.params.source ? [{
        source_id: request.params.source, kind: 'mcp', scope: request.params.expected_scope ?? 'user', state: 'listed', tools: [],
      }] : [] } }; break;
      case 'session/retryInitialization': result = {type:'initialization_retry_accepted'}; break;
      case 'session/summary': result = { type: 'session_summary', summary: this.summary(request.params.session_id) }; break;
      case 'schedule/catalog': result = { type: 'schedule_catalog', page: { entries: [], next: null } }; break;
      case 'schedule/list': result = { type: 'schedules', schedules: [], next_offset: null }; break;
      case 'session/searchMessages': result = { type: 'session_search_messages', hits: [], next_cursor: null, indexing: false }; break;
      case 'session/list': if (request.params.limit > 32) throw new Error('Native Session page limit is 32'); result = { type: 'sessions', sessions: [...this.snapshots.keys()].map(id => this.summary(id)).sort((a, b) => Date.parse(b.updated_at) - Date.parse(a.updated_at) || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0)).filter(row => !request.params.query || [row.id, row.name, row.preview].some(text => text?.toLowerCase().includes(request.params.query!.toLowerCase()))).slice(request.params.offset, request.params.offset + request.params.limit) }; break;
      case 'session/read': result = { type: 'session', idle_history_generation: this.idleHistory.has(id) ? this.summary(id).ownership_generation : undefined, session: { id, name: this.summary(id).name, active_node: this.summary(id).active_node, active_conversation_id: (this.nodeSnapshots.get(this.summary(id).active_node) ?? this.snapshots.get(id)!).conversation_id, node_count: 1, created_at: '0', updated_at: '0' } }; break;
      case 'session/name': {
        const summary = this.summary(id);
        this.summaries.set(id, { ...summary, name: request.params.name });
        result = { type: 'session', session: { id, name: request.params.name, active_node: summary.active_node, active_conversation_id: (this.nodeSnapshots.get(summary.active_node) ?? this.snapshots.get(id)!).conversation_id, node_count: 1, created_at: '0', updated_at: '0' } };
        break;
      }
      case 'session/node': {
        const nodeId = request.params.node_id;
        const history = this.nodeSnapshots.get(nodeId) ?? (nodeId === this.summary(id).active_node ? this.snapshots.get(id) : undefined);
        if (!history) throw new RpcFailure({ code: -32000, message: 'Unknown Node', data: { kind: 'unknown_node', session_id: id, node_id: nodeId } });
        this.threadSessions.set(history.conversation_id,id);
        result = { type: 'node', node: { id: nodeId, conversation_id: history.conversation_id, ordinal: '1', origin: { type: 'new' } } }; break;
      }
      case 'session/tree': {
        const nodes = [{ id: this.summary(id).active_node, conversation_id: (this.nodeSnapshots.get(this.summary(id).active_node) ?? this.snapshots.get(id)!).conversation_id }, ...[...this.nodeSnapshots].map(([id, snapshot]) => ({ id, conversation_id: snapshot.conversation_id }))];
        result = { type: 'tree', nodes: nodes.slice(request.params.offset, request.params.offset + request.params.limit).map((node, i) => ({ ...node, ordinal: String(i), origin: { type: 'new' }, created_at: '0' })), next_offset: null }; break;
      }
      case 'session/statistics': {
        const selected = this.nodeSnapshots.get(request.params.node_id ?? '') ?? this.snapshots.get(id)!;
        result = { type: 'session_statistics', conversation_id: selected.conversation_id,
          read_cut: checkpoint(selected).read_cut, occupancy: selected.context?.occupancy,
          statistics: selected.transcript.statistics ?? { turns: '0', steps: '0', completed_responses: '0', model_requests: '0', requests_with_usage: '0' } }; break;
      }
      case 'session/traceHistory': {const selected=this.nodeSnapshots.get(request.params.node_id??'')??this.snapshots.get(id)!;result={type:'session_trace_history',conversation_id:selected.conversation_id,page:{...selected.trace,read_cut:selected.trace.read_cut??checkpoint(selected).read_cut}};break;}
      case 'session/traceHistoryDetail': result = { type: 'session_trace_history_detail', conversation_id: (this.nodeSnapshots.get(request.params.node_id ?? '') ?? this.snapshots.get(id)!).conversation_id, page: traceReceipt(this.traceDetails.get(request.params.record_id) ?? null).page }; break;
      case 'session/history': {
        const history = (request.params.node_id ? this.nodeSnapshots.get(request.params.node_id) : undefined) ?? this.snapshots.get(request.params.session_id)!;
        if (!history) throw new RpcFailure({ code: -32000, message: 'Unknown Session' });
        const at = request.params.at, entries = history.transcript.entries ?? [];
        const target = at.type === 'message' ? entries.find(entry => entry.item.type === 'message' && entry.item.message.id === at.id) : undefined;
        if (at.type === 'message' && !target) throw new RpcFailure({ code: -32000, message: 'Unknown Message', data: { kind: 'operation_failed' } });
        const selected = at.type === 'older' ? entries.filter(entry => BigInt(entry.cursor) < BigInt(at.before)).slice(-request.params.limit) : at.type === 'newer' ? entries.filter(entry => BigInt(entry.cursor) > BigInt(at.after)).slice(0, request.params.limit) : target ? entries.slice(Math.max(0, entries.indexOf(target) - Math.floor(request.params.limit / 2)), Math.max(0, entries.indexOf(target) - Math.floor(request.params.limit / 2)) + request.params.limit) : entries.slice(-request.params.limit);
        result = { type: 'session_history', conversation_id: history.conversation_id, window: { statuses: at.type === 'latest' || at.type === 'message' && !at.cut ? history.statuses : undefined, cut: 'cut' in at && at.cut ? at.cut : { conversation_id: history.conversation_id, through: '1000', journal: '1000', transcript: '1000', mutation_revision: '0' ,ledger_through:'0',surface_revision:'0',transcript_total:'0',pending_through:'0',pending_total:'0'}, target_cursor: target?.cursor, page: { ...history.transcript, entries: selected } } }; break;
      }
      case 'thread/resume': {
        this.reservations.get(socket)?.delete(id);
        const attachedSnapshot = [this.snapshots.get(id),...this.nodeSnapshots.values()].find(value=>value?.conversation_id===request.params.threadId)!;
        if (this.loaded.has(id) && this.residentConversations.get(id) !== attachedSnapshot.conversation_id) throw new RpcFailure({ code: -32000, message: 'Session already resident in another Conversation', data: { kind: 'operation_failed' } });
        if (!this.loaded.has(id)) { this.loaded.add(id); this.residentConversations.set(id, attachedSnapshot.conversation_id); this.coldLoads.set(id, (this.coldLoads.get(id) ?? 0) + 1); }
        const targets = this.targets.get(socket) ?? new Map<string, AttachmentTarget>();
        targets.set(id, { node_id: [...this.nodeSnapshots].find(([,value]) => value === attachedSnapshot)?.[0] ?? this.summary(id).active_node, session_id: id, conversation_id: attachedSnapshot.conversation_id, runtime_incarnation: String(9007199254740992n + BigInt(this.coldLoads.get(id)!)), attachment_id: `${id}-${++this.attachmentSequence}` });
        this.targets.set(socket, targets);
        this.maxClaims = Math.max(this.maxClaims, targets.size);
        result = {type:'attached', target: this.target(id, socket), configuration_revision:'0', attachment_kind:'writable', observation_source:'live'}; break;
      }
      case 'session/attachmentStatus': result={type:'attachment_status',target:this.targets.get(socket)?.get(request.params.session_id)??null,configuration_revision:'0'};break;
      case 'session/editorRead': return editorPage(request.params.locator,this.editors.get(JSON.stringify(request.params.locator))??[],request.params.block_index,Number(request.params.offset),request.params.max_bytes);
      case 'session/projections': result = { type: 'projections', page: { records: request.params.after === '0' && this.snapshots.get(request.params.target.session_id)?.context?.projection_head ? [this.snapshots.get(request.params.target.session_id)!.context!.projection_head!] : [], next_activation: null } }; break;
      case 'session/configuration': result = { type: 'session_configuration', projection:(null) }; break;
      case 'configuration/sourcesRead': result = { type: 'source_settings', projection:boundedSettings(cfg3Source()) }; break;
      case 'session/turns': {
        const selected = this.nodeSnapshots.get(request.params.node_id ?? '') ?? this.snapshots.get(id)!;
        result = { type: 'conversation_turns', page: { cut: readCut(selected.conversation_id), offset: 0, total: '0', turns: [] } }; break;
      }
      case 'session/settings': result = settingsReceipt({ cwd: `/workspace/${id}` },'0'); break;
      case 'session/checkpoint': {
        const source=this.snapshots.get(id)?.conversation_id===request.params.target.conversation_id?this.snapshots.get(id)!:[...this.nodeSnapshots.values()].find(value=>value.conversation_id===request.params.target.conversation_id)!;
        this.checkpointSources.set(source.conversation_id,{cursor:String(this.cursor),value:JSON.stringify(source)});
        result={type:'checkpoint',checkpoint:checkpoint(source,String(this.cursor))};break;
      }
      case 'session/subscribe': {

        result = { type: 'subscribed', target:request.params.target, registration_id:`registration-${++this.registrationSequence}`, after_cursor: request.params.after_cursor }; this.registrations.set(JSON.stringify(request.params.target),result.registration_id); break; }
      // Inspection detail is served per record, so the fixture answers from
      // the details its scenario staged and reports absence otherwise.
      case 'session/traceDetail': result = traceReceipt(this.traceDetails.get(request.params.record_id) ?? null); break;
      case 'session/traceLive': result = { type: 'trace_live', observation: emptyTraceLive }; break;
      case 'thread/tools/provide': return { type: 'thread_tools_provided' };
      case 'session/detach': {
        const thread=this.targets.get(socket)?.get(id)?.conversation_id;
        for(const [requestId,pending] of this.callbackRequests)if(pending.thread===thread)socket.deliver({jsonrpc:'2.0',method:'serverRequest/resolved',params:{requestId,threadId:pending.thread}});
        this.targets.get(socket)!.delete(id); result = { type: 'detached' }; break;
      }
      case 'session/switchNode': {
        this.targets.get(socket)!.delete(id);
        const conversation = (this.nodeSnapshots.get(request.params.node_id) ?? this.snapshots.get(id)!).conversation_id;
        this.loaded.add(id); this.residentConversations.set(id, conversation);
        this.coldLoads.set(id, (this.coldLoads.get(id) ?? 0) + 1);
        this.summaries.set(id, { ...this.summaries.get(id), active_node: request.params.node_id });
        result = { type: 'session', session: { id, node_count: 1, active_node: request.params.node_id, active_conversation_id: conversation, created_at: '0', updated_at: '0' } }; break;
      }
      case 'inbound/queue': {const acceptance={message_id:'accepted-user',inbound_sequence:'1'};this.inputAcceptances.set(JSON.stringify([request.params.target.conversation_id,request.params.inputId]),acceptance);result={type:'inbound_accepted',...acceptance};break;}
      case 'inbound/submissionLookup': result={type:'inbound_submission',acceptance:this.inputAcceptances.get(JSON.stringify([request.params.target.conversation_id,request.params.inputId]))??null};break;
      case 'turn/start': case 'turn/steer':
        this.inputAcceptances.set(JSON.stringify([request.params.target.conversation_id,request.params.inputId]), {message_id:'accepted-user',inbound_sequence:'1'});
        result = { type: 'turn_input_accepted',turnId:'attempt-A',disposition:request.method==='turn/start'?'started':'steered', message_id: 'accepted-user', inbound_sequence: '1' }; break;
      case 'turn/interrupt': result = { type: 'cancellation_accepted', attempt_id: 'attempt-A' }; break;
      case 'goal/control': {
        // Deterministic stand-in for GoalDomain CAS: stale refs refuse with the
        // native serialized rejection; only a successful mutation bumps revision.
        const next = structuredClone(this.snapshots.get(id)!);
        const control = request.params.control;
        const current = next.goal?.current;
        if (control.action === 'show') { result = domainReceipt('goal', [next.goal]); break; }
        if (control.action === 'create' && next.goal && (!current || current.phase === 'complete')) {
          next.goal.current = { reference: { id: 'created-goal', revision: '1' }, phase: 'active', activation: 'armed', objective: control.objective,
            autonomous_round_budget: control.budget ?? 10, autonomous_rounds_consumed: 0, origin: { kind: 'runtime_control' },
            fields: [], objective_deferred: false, blocked_reason_deferred: false, last_round_message_id_deferred: false };
          this.snapshots.set(id, next); this.cursor++; result = goalReceipt(next.goal); break;
        }
        if (control.action !== 'mutate' || !next.goal || !current) throw new RpcFailure({ code: -32602, message: JSON.stringify({ reason: 'No current Goal', current: null }), data: { kind: 'invalid_params' } });
        if (current.reference.id !== control.expected.id || current.reference.revision !== control.expected.revision) {
          throw new RpcFailure({ code: -32602, message: JSON.stringify({ reason: 'Stale GoalRef; observe current state before trying again', current }), data: { kind: 'invalid_params' } });
        }
        const mutation = control.mutation;
        if (mutation.action === 'pause') { current.phase = 'paused'; current.activation = 'disarmed'; }
        else if (mutation.action === 'block') { current.phase = 'blocked'; current.activation = 'disarmed'; current.blocked_reason = mutation.reason; }
        else if (mutation.action === 'complete') { current.phase = 'complete'; current.activation = 'disarmed'; }
        else if (mutation.action === 'resume') { current.phase = 'active'; current.activation = 'armed'; current.blocked_reason = null; }
        else if (mutation.action === 'edit') current.objective = mutation.objective;
        else if (mutation.action === 'budget') {
          if (mutation.rounds < 1 || mutation.rounds < current.autonomous_rounds_consumed) {
            throw new RpcFailure({ code: -32602, message: JSON.stringify({ reason: 'Invalid Goal transition or value', current }), data: { kind: 'invalid_params' } });
          }
          current.autonomous_round_budget = mutation.rounds;
        }
        current.reference = { ...current.reference, revision: String(BigInt(current.reference.revision) + 1n) };
        this.snapshots.set(id, next); this.cursor++;
    const entry=this.statusFor(id);
    for(const socket of this.sockets)if(!socket.closed)socket.deliver({jsonrpc:'2.0',method:'thread/status/changed',params:entry});
        result = goalReceipt(next.goal); break;
      }
      case 'agent/statistics': return { type: 'agent_statistics', metrics: { statistics: { turns: '0', steps: '0', completed_responses: '0', model_requests: '0', requests_with_usage: '0' }, occupancy: null, duration: { settled_ms: '0', active: null } } };
      case 'agent/observeCancel': return {type:'agent_observe_cancelled',accepted:true};
      case 'agent/observe': result = childConversation({entries:[]},request.params.agent_id); break;
      case 'agent/turns': return { type: 'conversation_turns', page: { cut: { conversation_id: this.snapshots.get(id)?.agents?.find(agent => agent.agent_id === request.params.agent_id)?.child_conversation_id ?? 'conversation-worker', through: '0', journal: '0', transcript: '0', mutation_revision: '0' ,ledger_through:'0',surface_revision:'0',transcript_total:'0',pending_through:'0',pending_total:'0'}, offset: 0, total: "0", turns: [] } };
      case 'agent/transcript': return { type: 'transcript_window', window: { cut: { conversation_id: this.snapshots.get(id)?.agents?.find(agent => agent.agent_id === request.params.agent_id)?.child_conversation_id ?? 'conversation-worker', through: '0', journal: '0', transcript: '0', mutation_revision: '0' ,ledger_through:'0',surface_revision:'0',transcript_total:'0',pending_through:'0',pending_total:'0'}, page: { entries: [] } } };
      case 'plugin/list': return { type: 'plugins', page: { target: request.params.target, authority: 'server', revision: '0', diagnostics: [], session: request.params.target.kind === 'session' ? { session_id: request.params.target.session_id, settings_revision: 0 } : null, data: [] } };
      case 'session/models': return domainReceipt('model_catalog.models',({ models: [] }).models??[]);
      default: throw new Error(`Fixture needs an explicit native result for ${request.method}`);
    }
    return result;
  }
  /** The native post-commit Session metadata invalidation (Issue #386).
   * Carries no metadata and no attachment target: the client must reread. */
  invalidateSummary(id: string, socket = this.socket, catalog_changed = false) {
    socket.deliver({ jsonrpc: '2.0', method: 'session/summaryInvalidated', params: { session_id: id, catalog_changed } });
  }
  /** A real read-domain append preserves the currently admitted Attempt identity/phase. */
  advanceJournal(cursor: string, id = 'A') {
    const current = this.client.getSnapshot().views[id].checkpoint!;
    const next = checkpoint(current.snapshot, cursor);
    next.snapshot = {...next.snapshot, trace: {...current.snapshot.trace, read_cut: current.snapshot.trace.read_cut ?? current.read_cut}};
    this.cursor = BigInt(cursor);
    this.socket.view(this.target(id), next);
  }
  durableUpdate(id: string, next: ViewSnapshot) {
    this.snapshots.set(id,next);this.cursor++;
    this.socket.view(this.target(id),checkpoint(next,String(this.cursor)));
  }
  async update(id: string, next: ViewSnapshot) {
    this.snapshots.set(id, next); this.cursor++;
    const entry=this.statusFor(id);
    for(const socket of this.sockets)if(!socket.closed)socket.deliver({jsonrpc:'2.0',method:'thread/status/changed',params:entry});
    const target=this.target(id);
    if (!target) return;
    this.socket.view(target,checkpoint(next,String(this.cursor)));
    this.publishInteractions(id,this.socket);
  }
}

export function readingWindow(page: import('../../protocol/app-server/v110').ViewTranscriptPage) { return { cut: { conversation_id: 'conversation-A', through: '1000', journal: '1000', transcript: '1000', mutation_revision: '0' ,ledger_through:'0',surface_revision:'0',transcript_total:'0',pending_through:'0',pending_total:'0'}, page }; }

export const utf8Length = (text: string) => new TextEncoder().encode(text).length;

export function settingsReceipt(settings: import('../../protocol/app-server/v110').SessionPersistentState,revision='0'): Extract<import('../../protocol/app-server/v110').MethodResult,{type:'settings'}> {return {type:'settings',projection:{revision,cwd:settings.cwd,inline:settings,reference:null}};}

export function domainReceipt(domain:string,items:unknown[],options:{total?:number;next?:number|null}={}):Extract<import('../../protocol/app-server/v110').MethodResult,{type:'domain_page'}>{const cut=checkpoint(snapshot()).read_cut;return {type:'domain_page',page:{domain,read_cut:cut,total:String(options.total??items.length),items:items.map((value,index)=>({offset:String(index),identity:String(index),value,content:[],deferred:false})),next_offset:options.next==null?null:String(options.next)}};}
export function jobReceipt(job:Pick<import('../../protocol/app-server/v110').ViewJob,'job_id'|'state'> & Partial<Omit<import('../../protocol/app-server/v110').ViewJob,'job_id'|'state'>>):Extract<import('../../protocol/app-server/v110').MethodResult,{type:'job_outcome'}>{return {type:'job_outcome',job_id:job.job_id,state:job.state};}
export function goalReceipt(view:import('../../protocol/app-server/v110').ViewGoal):Extract<import('../../protocol/app-server/v110').MethodResult,{type:'goal_mutation'}>{return {type:'goal_mutation',reference:view.current?.reference??null};}
export function compactReceipt(context:Partial<import('../../protocol/app-server/v110').ViewContext>):Extract<import('../../protocol/app-server/v110').MethodResult,{type:'context_compacted'}>{return {type:'context_compacted',compaction:context.latest_compaction??null};}

export function readCut(conversation_id=snapshot().conversation_id):import('../../protocol/app-server/v110').ConversationReadCut {return {conversation_id,through:'0', journal:'0',transcript:'0',mutation_revision:'0',ledger_through:'0',surface_revision:'0',transcript_total:'0',pending_through:'0',pending_total:'0'};}

export function applicationReceipt(value:import('../../protocol/app-server/v110').ConfigurationApplication):import('../../protocol/app-server/v110').BoundedSessionApplication;
export function applicationReceipt(value:null|undefined):null;
export function applicationReceipt(value:import('../../protocol/app-server/v110').ConfigurationApplication|null|undefined):import('../../protocol/app-server/v110').BoundedSessionApplication|null;
export function applicationReceipt(value:import('../../protocol/app-server/v110').ConfigurationApplication|null|undefined):import('../../protocol/app-server/v110').BoundedSessionApplication|null{return value==null?null:{scope:value.scope,sources:value.sources,version:value.version,inline:value,reference:null};}

export function traceReceipt(detail:TraceDetail|null|undefined){return domainReceipt('trace.records.1.detail',detail==null?[]:[detail]);}
/** Authoritative projection read-domain fixture, separate from all canonical rows. */
export function projectionHead(text = '## Preserved context\n\nNative summary facts.', inherited = false): import('../../protocol/app-server/v110').LiveProjectionHeadView {
  return {checkpoint_id:'checkpoint-1',activation_id:'1',transcript_anchor:'2',base_frontier:'100',activation_ledger:'100',
    origin:{conversation_id:'conv_36524fd8-f674-7fc2-8125-06d01fee0e18',activation:'1',completed_journal:'200'},
    destination_installation:inherited?'installation:fixture':null,original_items:1,derived_items:1,
    summary_preview:{text,truncated:false}};
}
