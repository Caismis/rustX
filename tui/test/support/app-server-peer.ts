import {threadFor} from '../../../protocol/app-server/testing.ts';
import {sessionView} from './fixtures.ts';

import { PassThrough } from "node:stream";

import { decodeServerOutput } from "../../src/protocol/decoder.ts";
import { encodeRecord } from "../../src/protocol/jsonl.ts";
import {
  BaseTransport,
  TransportClosedError,
  type TransportCloseReason,
} from "../../src/app-server/transport.ts";
import type {
  AttachmentTarget,
  MethodName,
  MethodParams,
  MethodResult,
  Notification,
  Request,
  AppServerRequestId,
  RpcError,
  RuntimeClientCursor,
  RuntimeClientEvent,
  UserInputBlock,
} from "../../src/protocol/app-server.ts";

type EditorBlocks = (UserInputBlock | null)[];

type SubscribedSeed=Omit<Extract<MethodResult,{type:'subscribed'}>,'target'|'registration_id'> & Partial<Pick<Extract<MethodResult,{type:'subscribed'}>,'target'|'registration_id'>>;
const registrations=new Map<string,string>();
let nextRegistration=0;
export function registrationId(target:AttachmentTarget):string{return registrations.get(JSON.stringify(target))??"unregistered";}
function receipt(id:AppServerRequestId,result:MethodResult|SubscribedSeed,log:RequestLog):MethodResult {
 if(result.type!=='subscribed') return result;
 const request=log.matching('session/subscribe').find(row=>row.id===id);
 if(!request || request.method!=='session/subscribe') throw new Error('Subscription requires its exact request owner');
 const registration_id=result.registration_id??`fixture-registration-${++nextRegistration}`;
 registrations.set(JSON.stringify(request.params.target),registration_id);
 return {...result,target:result.target??request.params.target,registration_id};
}
export type ObservedRequest = Request;

class RequestLog {
  readonly #requests: ObservedRequest[] = [];
  readonly #waiters: Array<() => void> = [];

  get requests(): readonly ObservedRequest[] {
    return this.#requests;
  }

  matching(method: string): readonly ObservedRequest[] {
    return this.#requests.filter((request) => request.method === method);
  }

  count(method: string): number {
    return this.matching(method).length;
  }

  record(request: ObservedRequest): void {
    this.#requests.push(request);
    for (const waiter of this.#waiters.splice(0)) {
      waiter();
    }
  }

  async awaitRequests(count: number): Promise<readonly ObservedRequest[]> {
    while (this.#requests.length < count) {
      await new Promise<void>((resolve) => this.#waiters.push(resolve));
    }
    return this.#requests;
  }

  async awaitMethod(
    method: string,
    count = 1,
  ): Promise<readonly ObservedRequest[]> {
    while (this.count(method) < count) {
      await new Promise<void>((resolve) => this.#waiters.push(resolve));
    }
    return this.matching(method);
  }
}

export class FakeTransport extends BaseTransport {
  readonly log = new RequestLog();
  readonly answered = new Set<AppServerRequestId>();
  readonly results = new Map<AppServerRequestId, MethodResult>();
  readonly replies: import("../../../protocol/app-server/v108.ts").ClientReply[] = [];
  async nextPending(method:MethodName):Promise<ObservedRequest>{
    for(;;){const pending=this.log.matching(method).find(row=>!this.answered.has(row.id));if(pending)return pending;await this.log.awaitMethod(method,this.log.count(method)+1);}
  }
  #disposed = false;
  #pendingInteractions:import('../../../protocol/app-server/v108.ts').RuntimeClientInteractionHeader[]=[];
  publishInteraction(thread:string,interaction:import('../../../protocol/app-server/v108.ts').RuntimeClientInteractionHeader) {
    this.deliver({jsonrpc:'2.0',id:`callback:${interaction.interaction.conversation_id}:${interaction.interaction.interaction_id}`,method:'item/interaction/request',params:{threadId:thread,interaction}});
  }
  scriptedReply?: (request:ObservedRequest)=>MethodResult|undefined;
  readonly #threadSnapshots = new Map<string, import('../../../protocol/app-server/v108.ts').Thread>();
  stageThread(thread: import('../../../protocol/app-server/v108.ts').Thread): void { this.#threadSnapshots.set(thread.id, thread); }
  #editors=new Map<string,EditorBlocks>();
  editor(session:{id:string,active_node:string},content:EditorBlocks|null|undefined) {
    if(content==null)return null;
    const locator={session_id:session.id,node_id:session.active_node,source_session:session.id,source_node:session.active_node,source_surface_revision:'1'};
    this.#editors.set(JSON.stringify(locator),content);return locator;
  }

  override describe(): string {
    return "fake";
  }

  transportCount(method: string): number {
    return this.log.count(method);
  }

  get disposed(): boolean {
    return this.#disposed;
  }

  protected override writeMessage(message: unknown): Promise<void> {
    if (message && typeof message === 'object' && !('method' in message) && ('result' in message || 'error' in message)) {
      this.replies.push(message as import('../../../protocol/app-server/v108.ts').ClientReply); return Promise.resolve();
    }
    const request=message as ObservedRequest;
    this.log.record(request);
    const reply=this.scriptedReply?.(request);
    if(reply)queueMicrotask(()=>this.respond(request.id,reply));
    if (!reply && request.method === 'thread/status/read') {
      const data = request.params.threadIds.map(threadId => {
        const thread = this.#threadSnapshots.get(threadId);
        return thread && { threadId, status: thread.status, revision: thread.statusRevision, runtimeIncarnation: thread.runtimeIncarnation };
      });
      if (data.every(entry => entry !== undefined)) queueMicrotask(() => this.respond(request.id, { type: 'thread_statuses', data }));
    }
    if(request.method==='thread/read') {
      const thread=this.#threadSnapshots.get(request.params.threadId);
      if(thread)queueMicrotask(()=>this.respond(request.id,{type:'thread',thread}));
    }
    if(request.method==='session/editorRead')queueMicrotask(()=>{
      const {locator,block_index,max_bytes}=request.params;const offset=Number(request.params.offset);
      const content=this.#editors.get(JSON.stringify(locator))??[],block=content[block_index];
      const next_block=block_index+1<content.length?block_index+1:null;
      if(!block){this.respond(request.id,{type:'editor_page',page:{locator,block_index,next_block,upload:null,chunk:null}});return;}
      if(block.type==='upload'){this.respond(request.id,{type:'editor_page',page:{locator,block_index,next_block,upload:{session_id:block.session_id,batch_id:block.batch_id,name: block.name, token:block.token},chunk:null}});return;}
      const data=Buffer.from(block.text,'utf8'),end=Math.min(offset+max_bytes,data.length);
      this.respond(request.id,{type:'editor_page',page:{locator,block_index,next_block,upload:null,chunk:{content_ref:{conversation_id:'conv_01900000-0000-7000-8000-000000000002',source:{type:'canonical_message_block',component:'payload',locator:{type:"by_message_id",message_id:'editor-fixture'},block_index},representation:'utf8_text',content_revision:1,readable_end:data.length},offset,data_base64:data.subarray(offset,end).toString('base64'),end_offset:end,readable_end:data.length,next_offset:end<data.length?end:null,complete:end===data.length}}});
    });
    return Promise.resolve();
  }

  protected override disposeTransport(): void {
    this.#disposed = true;
  }

  override deliver(record: unknown): void {
    super.deliver(record);
  }

  respond(id: AppServerRequestId, result: MethodResult|SubscribedSeed): void {
    this.answered.add(id);
    const record={jsonrpc:"2.0",id,result:receipt(id,result,this.log)};
    this.results.set(id, record.result);
    if(!decodeServerOutput(record))throw new Error(`Invalid scripted result ${JSON.stringify(record).slice(0,4096)}`);
    this.deliver(record);
    if(record.result.type==='checkpoint')this.#pendingInteractions=record.result.checkpoint.snapshot.pending_interactions??[];
    if(record.result.type==='subscribed')for(const header of this.#pendingInteractions)this.publishInteraction(record.result.target.conversation_id,header);
  }

  respondError(id: AppServerRequestId, error: RpcError): void {
    this.answered.add(id);
    this.deliver({ jsonrpc: "2.0", id, error });
  }

  emit(
    target: AttachmentTarget,
    cursor: RuntimeClientCursor,
    event: RuntimeClientEvent,
  ): void {
    this.deliver(notification("session/event", { target, cursor, event }));
    for(const fact of event.type==='projection_transition'||event.type==='projection_delta'?event.events:[event]) {
      if(fact.type==='interaction_pending')this.publishInteraction(target.conversation_id,fact.interaction);
      if(fact.type==='checkpoint_advanced')for(const header of fact.checkpoint.snapshot.pending_interactions??[])this.publishInteraction(target.conversation_id,header);
    }
  }

  notify(notificationMessage: Notification): void {
    this.deliver(notificationMessage);
  }

  fail(reason: TransportCloseReason, message = "scripted transport failure"): void {
    this.terminate(new TransportClosedError(reason, message));
  }
}

/**
 * The typed `params` of one observed request.
 *
 * `Request` is a union over the whole method vocabulary, so reading a
 * method-specific field needs the discriminator. Asserting it here keeps every
 * call site honest about which method it is inspecting.
 */
export function paramsOf<M extends MethodName>(
  request: ObservedRequest,
  method: M,
): MethodParams<M> {
  if (request.method !== method) {
    throw new Error(`expected a ${method} request, observed ${request.method}`);
  }
  return request.params as MethodParams<M>;
}

export function notification<M extends Notification["method"]>(
  method: M,
  params: M extends 'session/event' ? Omit<Extract<Notification,{method:'session/event'}>['params'],'registration_id'> & {registration_id?:string} : M extends 'session/resyncRequired' ? Omit<Extract<Notification,{method:'session/resyncRequired'}>['params'],'registration_id'|'reason'|'checkpoint_required'> & {registration_id?:string,reason?:Extract<Notification,{method:'session/resyncRequired'}>['params']['reason'],checkpoint_required?:boolean} : Extract<Notification,{method:M}>['params'],
): Notification {
  if(method==='session/event'||method==='session/resyncRequired') {
    const value=params as Extract<Notification,{method:'session/resyncRequired'}>['params'];
    return {jsonrpc:'2.0',method,params:{...(method==='session/resyncRequired'?{reason:'replay_unavailable',checkpoint_required:true}:{}),...value,registration_id:value.registration_id??registrations.get(JSON.stringify(value.target))??'unregistered'}} as Notification;
  }
  return { jsonrpc: "2.0", method, params } as Notification;
}

export class ScriptedAppServer {
  readonly serverOutput = new PassThrough();
  readonly clientOutput = new PassThrough();
  readonly log = new RequestLog();
  #pendingBytes = "";

  constructor() {
    this.clientOutput.on("data", (chunk: Buffer) => {
      this.#pendingBytes += chunk.toString("utf8");
      for (;;) {
        const lf = this.#pendingBytes.indexOf("\n");
        if (lf === -1) {
          break;
        }
        const record = this.#pendingBytes.slice(0, lf);
        this.#pendingBytes = this.#pendingBytes.slice(lf + 1);
        this.log.record(JSON.parse(record) as ObservedRequest);
      }
    });
  }

  get requests(): readonly ObservedRequest[] {
    return this.log.requests;
  }

  awaitRequests(count: number): Promise<readonly ObservedRequest[]> {
    return this.log.awaitRequests(count);
  }

  awaitMethod(method: string, count = 1): Promise<readonly ObservedRequest[]> {
    return this.log.awaitMethod(method, count);
  }

  respond(id: AppServerRequestId, result: MethodResult|SubscribedSeed): void {
    this.writeRecord({ jsonrpc: "2.0", id, result:receipt(id,result,this.log) });
  }

  respondError(id: AppServerRequestId, error: RpcError): void {
    this.writeRecord({ jsonrpc: "2.0", id, error });
  }

  emit(
    target: AttachmentTarget,
    cursor: RuntimeClientCursor,
    event: RuntimeClientEvent,
  ): void {
    this.writeRecord(notification("session/event", { target, cursor, event }));
  }

  writeRecord(record: unknown): void {
    this.serverOutput.write(encodeRecord(record));
  }

  writeRaw(bytes: string | Buffer): void {
    this.serverOutput.write(
      typeof bytes === "string" ? Buffer.from(bytes, "utf8") : bytes,
    );
  }

  endOutput(): void {
    this.serverOutput.end();
  }
}

export async function until(
  condition: () => boolean,
  what = "condition",
  timeoutMs = 30_000,
): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (!condition()) {
    if (Date.now() >= deadline) {
      throw new Error(`${what} never became true within ${timeoutMs}ms`);
    }
    await new Promise<void>((resolve) => {
      setTimeout(resolve, 1);
    });
  }
}

export function tick(): Promise<void> {
  return new Promise<void>((resolve) => setImmediate(resolve));
}

/** Answer one admitted attachment's separate read and registration boundaries. */
export async function followAttachment(transport:FakeTransport, target:AttachmentTarget, initial:import('../../src/protocol/app-server.ts').RuntimeClientSnapshot, cursor:RuntimeClientCursor) {
 const readCount=transport.log.count('session/checkpoint')+1;
 const read=(await transport.log.awaitMethod('session/checkpoint',readCount)).at(-1)!;
 const subscriptions=transport.log.count('session/subscribe')+1;
 transport.respond(read.id,{type:'checkpoint',checkpoint:{snapshot:{...initial,conversation_id:target.conversation_id},cursor,read_cut:{conversation_id:target.conversation_id,revision:cursor,through:cursor,domain_revisions:{},collection_cuts:{}},content:[],collections:[]}});
 const subscription=(await transport.log.awaitMethod('session/subscribe',subscriptions)).at(-1)!;
 const configurations=transport.log.count('session/configuration')+1;
 transport.respond(subscription.id,{type:'subscribed',target,after_cursor:cursor});
 const configuration=(await transport.log.awaitMethod('session/configuration',configurations)).at(-1)!;
 transport.stageThread({...threadFor(sessionView({id:target.session_id,active_conversation_id:target.conversation_id})),status:{type:'idle'},statusRevision:'1',runtimeIncarnation:target.runtime_incarnation});
 transport.respond(configuration.id,{type:'session_configuration',projection:(null)});
}

export async function resolveThreadMetadata(transport: FakeTransport, view: import('../../src/protocol/app-server.ts').SessionView) {
  const request = await Promise.race([transport.nextPending('session/read'),transport.nextPending('session/node')]);
  if (request.method === 'session/read') transport.respond(request.id,{type:'session',session:view});
  else if (request.method === 'session/node') transport.respond(request.id,{type:'node',node:{id:request.params.node_id,conversation_id:view.active_conversation_id,ordinal:'1',parent:null,origin:{type:'new'}}});
}

export function inputIdOf(request:ObservedRequest):string {
  if(!('inputId' in request.params)||typeof request.params.inputId!=='string'||!/^[a-f0-9-]{36}$/.test(request.params.inputId)) throw Error('Missing bounded input correlation');
  return request.params.inputId;
}
