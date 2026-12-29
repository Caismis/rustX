import { checkpointReadCutKey } from '../../../protocol/app-server/content-identity.ts';
import { FrozenInputReader, requestChoices, type InputSelection } from './request-input.ts';
import { ContentCache } from '../../../protocol/app-server/content-cache.ts';
import {traceCompactionCall,traceInspectionHead,traceInspectionMessage,validateCanonicalInspectionPage} from '../../../protocol/app-server/trace-inspection.ts';
import {traceFields,traceFieldKey} from '../../../protocol/app-server/trace-identity.ts';
import {readTraceSelectedWindow,readTraceFieldWindow} from '../../../protocol/app-server/trace-field.ts';
import { messageDescriptor } from '../../../protocol/app-server/message-descriptor.ts';
import { deliveryItemKey,deliveryPage as nativeDeliveryPage,readDeliveryMetadata as readOriginalDeliveryMetadata } from '../../../protocol/app-server/delivery-observation.ts';
import { attemptIdentityField, attemptIdentitySourceKey } from '../../../protocol/app-server/attempt-identity.ts';
import { deferredAttemptIdentities } from '../presentation/message-descriptors.ts';
import { deferredJournalFields as nativeJournalFields } from './journal-fields.ts';
import { domainItems, domainOriginalValue, domainValue, type DomainReader } from '../../../protocol/app-server/domain-observation.ts';
import { validateObservationCut } from '../../../protocol/app-server/observation.ts';
import { sameTarget } from "../../../protocol/app-server/attachment-identity.ts";
import type {
  AttachmentTarget, InteractionRef, MethodName, MethodParams, ResultType, ResultOf, RuntimeClientAgent,
  RuntimeClientTranscriptCursor, RuntimeClientTranscriptPage, SessionFileReference, AgentId,
} from "../protocol/app-server.ts";
import type { PresentationState } from "../presentation/state.ts";
import { appendDeliveryHead, appendTranscriptDeliveries, type DeliveryLocation, type DeliveryPage, type DeliveryRecord } from "../presentation/deliveries.ts";
import type { AppServerClient } from "./client.ts";
import type { DeliveryRangeReader } from "./delivery-files.ts";
import type { CheckpointPage, CheckpointReadCut, RuntimeClientCheckpoint } from "../../../protocol/app-server/v108.ts";
import type { SurfaceRevision, SessionUserMessageBoundaryObservation } from "../protocol/app-server.ts";



/** Native owner bound for one bounded page. */
export const SESSION_PROJECTION_PAGE_LIMIT = 32;
export const TRANSCRIPT_PROJECTION_PAGE_LIMIT = 32;

/** One bounded page of historical fork/branch boundaries. */
export interface BoundaryPage {
  /** The exact committed head the page was selected against. */
  surfaceRevision: SurfaceRevision;
  boundaries: SessionUserMessageBoundaryObservation[];
  nextOffset?: number;
}

/** Canonical evidence of a native read cut, independent of field order. */
export function readEvidence(value:unknown):string {
  return JSON.stringify(value,(_key,item)=>item&&typeof item==='object'&&!Array.isArray(item)?Object.fromEntries(Object.entries(item).filter(([,value])=>value!==undefined).sort(([left],[right])=>left.localeCompare(right))):item);
}

function committedDomain(domain: string) {
  return domain === 'messages' || domain === 'transcript.entries'
    || /^(trace\.records|journal|messages|context\.occupancy)(\.|$)/.test(domain);
}

function deliveryFileKey(file: SessionFileReference): string {
  return readEvidence({ ...file, description: file.description ?? null });
}

/** What one attached Session's readers read from their attachment owner. */
export interface SessionReadPort {
  client(): AppServerClient;
  /** Exact attachment calls; effects still meet the owner's control gate. */
  call<M extends Exclude<MethodName, 'delivery/cancel'>, T extends ResultType>(method: M, params: MethodParams<M>, expected: T): Promise<ResultOf<T>>;
  target(): AttachmentTarget;
  history(): { session_id: string; node_id: string | null };
  /** The owner's Session epoch; every read is fenced by the one it began in. */
  epoch(): number;
  released(): boolean;
  serverClosed(): boolean;
  checkpoint(): RuntimeClientCheckpoint | undefined;
  state(): PresentationState;
}

/**
 * The bounded native readers of one attached Session: Trace and projection
 * inspection viewports, deferred observation fields and original content
 * ranges, delivery history and bytes, child observation and transcript
 * pages, and finite domain pages. Every read is fenced by the owner's
 * Session epoch and attachment target, and none mutates the projection;
 * attachment lifecycle and the folded state stay with `AppServerSession`.
 */
export class SessionReaders {
  readonly #port: SessionReadPort;
  constructor(port: SessionReadPort) { this.#port = port; }
  #projectionHistory?: { epoch: number; target: AttachmentTarget; records: import('../protocol/app-server.ts').RuntimeClientProjectionHeadView[] };
  get projectionHistory() {
    const page = this.#projectionHistory;
    return page && page.epoch === this.#port.epoch() && sameTarget(page.target, this.#port.target()) && !this.#port.released() ? page.records : [];
  }
  #traceInspection?: {epoch:number;id:string;owned:()=>boolean;head?:import('../../../protocol/app-server/v108.ts').TraceInspectionHead;page?:import('../../../protocol/app-server/v108.ts').CheckpointPage;messages?:import('../../../protocol/app-server/v108.ts').TraceInspectionMessage[];compactionCalls?:import('../../../protocol/app-server/v108.ts').TraceInspectionCompactionCall[];collection?:import('../../../protocol/app-server/v108.ts').CheckpointPage};
  #currentTraceInspection() {
    const selected=this.#traceInspection;
    return selected?.head&&selected.page&&!this.#port.released()&&!this.#port.serverClosed()&&selected.epoch===this.#port.epoch()&&selected.owned() ? selected : undefined;
  }
  #traceHead?: {epoch: number; page: import('../../../protocol/app-server/v108.ts').TracePage};
  get traceHead() {
    return this.#traceHead?.epoch === this.#port.epoch() ? this.#traceHead.page : this.#port.checkpoint()?.snapshot.trace;
  }
  async requestChoices(before?: string) {
    const result = await requestChoices(this.#port, before);
    if (before == null && result.page.read_cut) {
      const cut = result.page.read_cut;
      validateObservationCut(cut, this.#port.target().conversation_id, null, cut.revision);
      const previous = this.traceHead?.read_cut;
      if (!previous || BigInt(cut.revision) >= BigInt(previous.revision)) {
        this.#traceHead = {epoch: this.#port.epoch(), page: result.page};
      }
    }
    return result;
  }
  async agentTraceRecords(agent: RuntimeClientAgent) {
    const epoch = this.#port.epoch();
    const {page} = await this.#port.call('agent/trace', {target: this.#port.target(), agent_id: agent.agent_id, limit: 32}, 'trace');
    if (this.#port.released() || this.#port.serverClosed() || this.#port.epoch() !== epoch || !page.read_cut) throw Error('Child Trace unavailable.');
    validateObservationCut(page.read_cut, agent.child_conversation_id, agent.activation_id, page.read_cut.revision);
    return page.records;
  }
  #frozenInput?: FrozenInputReader;
  frozenInput(selection: InputSelection) {
    if (!this.#frozenInput?.matches(selection)) this.#frozenInput = new FrozenInputReader(this.#port, selection);
    return this.#frozenInput;
  }
  async inspectTrace(recordId:string,owned:()=>boolean=()=>true) {
    if(typeof recordId!=='string'||!recordId||recordId.length>256)throw new Error('Invalid native Trace selection.');
    if(!owned())throw new Error('Trace inspection viewport was replaced.');
    const selected=this.#traceInspection={epoch:this.#port.epoch(),id:recordId,owned};
    const { page, conversation_id } = await this.#port.call('session/traceHistoryDetail',
      { ...this.#port.history(), record_id: recordId }, 'session_trace_history_detail');
    if (conversation_id !== this.#port.target().conversation_id) throw Error('Trace conversation changed.');
    if(this.#port.released()||this.#port.serverClosed()||selected.epoch!==this.#port.epoch()||this.#traceInspection!==selected||!owned())throw new Error('Trace inspection viewport was replaced.');
    validateObservationCut(page.read_cut,this.#port.target().conversation_id,null,page.cursor);
    const head=traceInspectionHead(page,recordId);
    if(!head)throw new Error('Selected Request fields are available through /content; this is not an inspection head.');
    Object.assign(selected,{head,page});
    return {head,page};
  }

  async agentTraceInspection(agent:RuntimeClientAgent,recordId:string,owned:()=>boolean) {
    const epoch=this.#port.epoch();
    const current=()=>!this.#port.released()&&!this.#port.serverClosed()&&epoch===this.#port.epoch()&&owned();
    if(!current()||!recordId||recordId.length>256)throw new Error('Child Trace view was replaced.');
    const {page}=await this.#port.call('agent/traceDetail',{target:this.#port.target(),agent_id:agent.agent_id,record_id:recordId},'domain_page');
    if(!current())throw new Error('Child Trace view was replaced.');
    validateObservationCut(page.read_cut,agent.child_conversation_id,agent.activation_id,page.cursor);
    const head=traceInspectionHead(page,recordId);
    if(!head)throw new Error('This selection is not a finite Trace inspection head.');
    return {head,page};
  }
  async agentInspectionPage(agent:RuntimeClientAgent,cut:import('../../../protocol/app-server/v108.ts').CheckpointReadCut,domain:string,offset:number,owned:()=>boolean) {
    const epoch=this.#port.epoch();
    const current=()=>!this.#port.released()&&!this.#port.serverClosed()&&epoch===this.#port.epoch()&&owned();
    validateObservationCut(cut,agent.child_conversation_id,agent.activation_id,cut.revision);
    if(!current())throw new Error('Child Trace view was replaced.');
    const {page}=await this.#port.call('conversation/checkpointPage',{target:this.#port.target(),agent_id:agent.agent_id,cut,domain,offset,limit:32},'checkpoint_page');
    if(!current()||page.domain!==domain||readEvidence(page.read_cut)!==readEvidence(cut)||page.cursor!==cut.revision)throw new Error('Child Trace page was replaced.');
    return page;
  }
  async readAgentTraceField(agent:RuntimeClientAgent,cut:import('../../../protocol/app-server/v108.ts').CheckpointReadCut,source:import('../../../protocol/app-server/v108.ts').TraceFieldSource,offset:number,owned:()=>boolean) {
    const epoch=this.#port.epoch(),target=this.#port.target();
    const current=()=>!this.#port.released()&&!this.#port.serverClosed()&&epoch===this.#port.epoch()&&owned();
    validateObservationCut(cut,agent.child_conversation_id,agent.activation_id,cut.revision);
    if(!current())throw new Error('Child Trace field was replaced.');
    if(source.type==='value') {
      const range=await readTraceFieldWindow(source,cut,offset,async at=>(await this.#port.call('conversation/checkpointValueRead',{target,agent_id:agent.agent_id,cut,domain:source.domain,item_offset:source.item_offset,path:source.path,offset:at,max_bytes:65536},'checkpoint_value_chunk')).chunk,current);
      return {...range,end:source.encoded_bytes,cut};
    }
    if(source.binding.content_ref.conversation_id!==cut.conversation_id)throw new Error('Child Trace content source was replaced.');
    const cache=new ContentCache((reference,at)=>this.readContent(reference,at,agent.agent_id));
    try {const range=await cache.read(source.binding.content_ref,offset,current);return {...range,end:source.binding.content_ref.readable_end,representation:source.binding.content_ref.representation,cut};}
    finally{cache.clear();}
  }

  get deferredJournalFields() {
    const fields = nativeJournalFields(this.#port.state().attempt), clock = this.#port.state().statistics?.latest_turn;
    if (clock?.attempt_id_deferred && clock.attempt_id_source) fields.push({ label: 'Turn attempt identity', reference: clock.attempt_id_source });
    return fields;
  }
  get deferredAttemptIdentities() {
    const fields=deferredAttemptIdentities(this.#port.state()),checkpoint=this.#port.checkpoint();
    if(checkpoint)for(const record of this.traceHead?.records ?? []){const source=record.location.attempt_id_source;if(source&&!fields.some(field=>attemptIdentitySourceKey(field.source)===attemptIdentitySourceKey(source)))fields.push({owner:`Trace ${record.id}`,source});}
    return fields;
  }
  get observationCollections() {
    const checkpoint=this.#port.checkpoint();
    if(!checkpoint)return [];
    const rows=new Map<string,{frontier:Pick<import('../../../protocol/app-server/v108.ts').CollectionFrontier,'domain'|'total'|'loaded'|'next_offset'>;cut:import('../../../protocol/app-server/v108.ts').CheckpointReadCut;inspection?:object}>((checkpoint.collections??[]).map(frontier=>[frontier.domain,{frontier,cut:checkpoint.read_cut}]));
    const trace=this.traceHead;
    for(const record of trace?.records ?? []){
      const cut=trace?.record_cuts?.[record.id]??trace?.read_cut??checkpoint.read_cut;
      for(const frontier of record.collections)rows.set(frontier.domain,{frontier,cut});
      const request=record.request;
      if(request?.context_next_offset!=null)rows.set(request.context_domain,{cut,frontier:{domain:request.context_domain,total:request.context_total,loaded:String(request.context_additions.length),next_offset:String(request.context_next_offset)}});
    }
    const selected=this.#currentTraceInspection();
    if(selected?.head&&selected.page){
      const cut=selected.page.read_cut,head=selected.head;
      for(const frontier of head.record.collections)rows.set(frontier.domain,{frontier,cut,inspection:selected});
      if(head.content.type==='compaction'){
        const page=head.content.page;
        rows.set(page.domain,{cut,inspection:selected,frontier:{domain:page.domain,total:page.total,loaded:String(page.items.length),next_offset:page.next_offset??null}});
        for(const call of selected.compactionCalls??page.items)rows.set(call.requests_domain,{cut,inspection:selected,frontier:{domain:call.requests_domain,total:call.request_count,loaded:'0',next_offset:call.request_count==='0'?null:'0'}});
      }
      if(head.content.type==='messages'){
        const page=head.content.page;
        rows.set(page.domain,{cut,inspection:selected,frontier:{domain:page.domain,total:page.total,loaded:String(page.items.length),next_offset:page.next_offset==null?null:String(page.next_offset)}});
        for(const message of selected.messages??page.items)for(const frontier of message.collections)rows.set(frontier.domain,{frontier,cut,inspection:selected});
      }
    }
    return [...rows.values()];
  }
  get deferredTraceFields() {
    const checkpoint=this.#port.checkpoint();
    if(!checkpoint)return [];
    const fields=new Map<string,{record:string;source:import('../../../protocol/app-server/v108.ts').TraceFieldSource;cut:import('../../../protocol/app-server/v108.ts').CheckpointReadCut;inspection?:object}>();
    const trace=this.traceHead;
    for(const record of trace?.records ?? []){
      const cut=trace?.record_cuts?.[record.id]??trace?.read_cut??checkpoint.read_cut;
      for(const source of traceFields(record))fields.set(traceFieldKey(source),{record:record.id,source,cut});
    }
    const selected=this.#currentTraceInspection();
    if(selected?.head&&selected.page){
      const head=selected.head,sources=traceFields(head.record);
      if(head.content.type==='tool'&&head.content.definition.type==='available')sources.push(head.content.definition.field);
      if(head.content.type==='messages')for(const message of selected.messages??head.content.page.items)sources.push(...message.fields);
      for(const source of sources)fields.set(traceFieldKey(source),{record:head.id,source,cut:selected.page.read_cut,inspection:selected});
    }
    return [...fields.values()];
  }
  get observationContent() {
    const selected=this.#currentTraceInspection(),collection=selected?.collection;
    return selected&&collection?collection.items.flatMap(item=>item.content.map(binding=>({binding,cut:collection.read_cut,inspection:selected,page:collection,item:item.offset}))):[];
  }
  async readObservationContent(selected:SessionReaders['observationContent'][number],offset:number) {
    const epoch=this.#port.epoch(),current=()=>!this.#port.released()&&!this.#port.serverClosed()&&epoch===this.#port.epoch()&&this.#currentTraceInspection()===selected.inspection&&selected.inspection.collection===selected.page;
    const reference=selected.binding.content_ref;
    if(reference.conversation_id!==selected.cut.conversation_id||!current())throw new Error('Original observation content was replaced.');
    const cache=new ContentCache((ref,at)=>this.readContent(ref,at,undefined,selected.cut));
    try{return {...await cache.read(reference,offset,current),representation:reference.representation,end:reference.readable_end,cut:selected.cut};}finally{cache.clear();}
  }
  async readTraceField(selected:SessionReaders['deferredTraceFields'][number],offset:number) {
    const epoch=this.#port.epoch(),target=this.#port.target(),identity=traceFieldKey(selected.source),cut=selected.cut;
    const current=()=>!this.#port.released()&&!this.#port.serverClosed()&&epoch===this.#port.epoch()&&(!selected.inspection||this.#traceInspection===selected.inspection)&&this.deferredTraceFields.some(field=>field.record===selected.record&&traceFieldKey(field.source)===identity&&field.inspection===selected.inspection);
    if(cut.conversation_id!==target.conversation_id||cut.activation_id!=null||!current())throw new Error('Trace field source was replaced.');
    const source=selected.source;
    if(source.type==='value') {
      const range=await readTraceFieldWindow(source,cut,offset,async at=>(await this.#port.call('session/traceValueRead',{...this.#port.history(),cut,domain:source.domain,item_offset:source.item_offset,path:source.path,offset:at,max_bytes:65536},'checkpoint_value_chunk')).chunk,current);
      return {...range,end:source.encoded_bytes,cut};
    }
    if(source.binding.content_ref.conversation_id!==cut.conversation_id)throw new Error('Trace content source was replaced.');
    const cache=new ContentCache((reference,at)=>this.readContent(reference,at,undefined,cut));
    try {const range=await cache.read(source.binding.content_ref,offset,current);return {...range,end:source.binding.content_ref.readable_end,representation:source.binding.content_ref.representation,cut};}
    finally{cache.clear();}
  }
  async readAttemptIdentity(reference:import('../../../protocol/app-server/v108.ts').AttemptIdentitySource,offset:number,
    capturedCut?:import('../../../protocol/app-server/v108.ts').CheckpointReadCut,agentId?:string) {
    const epoch=this.#port.epoch(),target=this.#port.target(),cut=capturedCut??this.#port.checkpoint()?.read_cut;
    const {domain,path,encodedBytes}=attemptIdentityField(reference),identity=attemptIdentitySourceKey(reference);
    if(!cut||!Number.isSafeInteger(encodedBytes)||encodedBytes<0||!Number.isSafeInteger(offset)||offset<0||offset>encodedBytes)throw new Error('Invalid native owner identity range.');
    const owned=()=>!this.#port.released()&&epoch===this.#port.epoch()&&(agentId!=null||this.deferredAttemptIdentities.some(field=>attemptIdentitySourceKey(field.source)===identity));
    if(!owned())throw new Error('Native owner identity view was replaced.');
    const selection = { cut, domain, item_offset: 0, path, offset, max_bytes: 65_536 };
    const { chunk } = agentId
      ? await this.#port.call('conversation/checkpointValueRead', { target, agent_id: agentId, ...selection }, 'checkpoint_value_chunk')
      : await this.#port.call('session/traceValueRead', { ...this.#port.history(), ...selection }, 'checkpoint_value_chunk');
    if(!owned()||readEvidence(chunk.cut)!==readEvidence(cut)||chunk.domain!==domain||chunk.item_offset!==0||chunk.representation!=='canonical_json_v1'||JSON.stringify(chunk.path)!==JSON.stringify(path)||chunk.offset!==offset||chunk.readable_end!==encodedBytes)throw new Error('Native owner identity evidence changed.');
    if(chunk.bytes_base64.length>87_384||chunk.bytes_base64.length%4!==0||chunk.bytes_base64.length/4*3-(chunk.bytes_base64.endsWith('==')?2:chunk.bytes_base64.endsWith('=')?1:0)>65_536)throw new Error('Encoded native identity exceeds the decoded byte bound.');
    const bytes=Buffer.from(chunk.bytes_base64,'base64'),end=offset+bytes.length;
    if(!Number.isSafeInteger(end)||bytes.length>65536||end>encodedBytes||offset<encodedBytes&&!bytes.length||(chunk.next_offset??null)!==(end<encodedBytes?end:null))throw new Error('Native owner identity did not advance exactly.');
    return {bytes,next:chunk.next_offset??undefined,end:encodedBytes,cut};
  }
  async readJournalField(reference:import('../../../protocol/app-server/v108.ts').JournalFieldRef,offset:number) {
    const checkpoint=this.#port.checkpoint(),epoch=this.#port.epoch();
    if(!checkpoint || !Number.isSafeInteger(offset)||offset<0 ||offset>reference.encoded_bytes)throw new Error('Invalid deferred native field range.');
    const identity=JSON.stringify(reference);
    if(!this.deferredJournalFields.some(field=>JSON.stringify(field.reference)===identity))throw new Error('Native field view was replaced.');
    const domain=`journal.${reference.sequence}`;
    const {chunk}=await this.#port.call('session/traceValueRead',{...this.#port.history(),cut:checkpoint.read_cut,domain,item_offset:0,path:reference.path,offset,max_bytes:65536},'checkpoint_value_chunk');
    if(this.#port.released() ||epoch!==this.#port.epoch() ||!this.deferredJournalFields.some(field=>JSON.stringify(field.reference)===identity) ||readEvidence(chunk.cut)!==readEvidence(checkpoint.read_cut) ||chunk.domain!==domain ||chunk.item_offset!==0 ||chunk.representation!=='canonical_json_v1' ||JSON.stringify(chunk.path)!==JSON.stringify(reference.path) ||chunk.offset!==offset ||chunk.readable_end!==reference.encoded_bytes)throw new Error('Deferred native field evidence changed.');
    if(chunk.bytes_base64.length>87_384 || chunk.bytes_base64.length%4!==0 || chunk.bytes_base64.length/4*3-(chunk.bytes_base64.endsWith('==')?2:chunk.bytes_base64.endsWith('=')?1:0)>65_536)throw new Error('Encoded native range exceeds the decoded byte bound.');
    const bytes=Buffer.from(chunk.bytes_base64,'base64');
    if(bytes.length>65536 ||offset+bytes.length>chunk.readable_end ||offset<chunk.readable_end&&bytes.length===0 ||(chunk.next_offset==null?offset+bytes.length!==chunk.readable_end:chunk.next_offset!==offset+bytes.length||chunk.next_offset>=chunk.readable_end))throw new Error('Deferred native field did not advance exactly.');
    return {bytes,next:chunk.next_offset??undefined};
  }

  async readChildJournalField(agentId:string,cut:import('../../../protocol/app-server/v108.ts').CheckpointReadCut,reference:import('../../../protocol/app-server/v108.ts').JournalFieldRef,offset:number) {
    if(!Number.isSafeInteger(offset)||offset<0||offset>reference.encoded_bytes)throw new Error('Invalid Child result byte range.');
    const epoch=this.#port.epoch(),target=this.#port.target(),domain=`journal.${reference.sequence}`;
    const {chunk}=await this.#port.call('conversation/checkpointValueRead',{target,agent_id:agentId,cut,domain,item_offset:0,path:reference.path,offset,max_bytes:65536},'checkpoint_value_chunk');
    if(chunk.bytes_base64.length>87_384 || chunk.bytes_base64.length%4!==0 || chunk.bytes_base64.length/4*3-(chunk.bytes_base64.endsWith('==')?2:chunk.bytes_base64.endsWith('=')?1:0)>65_536)throw new Error('Encoded native range exceeds the decoded byte bound.');
    const bytes=Buffer.from(chunk.bytes_base64,'base64');
    if(this.#port.released()||epoch!==this.#port.epoch()||readEvidence(chunk.cut)!==readEvidence(cut)||chunk.domain!==domain||chunk.item_offset!==0||chunk.representation!=='canonical_json_v1'||JSON.stringify(chunk.path)!==JSON.stringify(reference.path)||chunk.offset!==offset||chunk.readable_end!==reference.encoded_bytes||bytes.length>65536||offset+bytes.length>chunk.readable_end||offset<chunk.readable_end&&bytes.length===0||(chunk.next_offset==null?offset+bytes.length!==chunk.readable_end:chunk.next_offset!==offset+bytes.length||chunk.next_offset>=chunk.readable_end))throw new Error('Child result evidence changed.');
    return {bytes,next:chunk.next_offset??undefined};
  }


  /**
   * Reads one bounded durable transcript page by its exclusive older boundary.
   * Callers pass the previous page's `next_cursor` unchanged.
   */
  async transcriptPage(
    beforeCursor?: RuntimeClientTranscriptCursor,
    limit = TRANSCRIPT_PROJECTION_PAGE_LIMIT,
  ): Promise<RuntimeClientTranscriptPage> {
    const epoch = this.#port.epoch();
    const current = () => !this.#port.released() && !this.#port.serverClosed() && this.#port.epoch() === epoch;
    if (!current()) throw Error('History source unavailable.');
    const { conversation_id, window } = await this.#port.call(
      'session/history',
      { ...this.#port.history(), at: beforeCursor ? { type: 'older', before: beforeCursor } : { type: 'latest' }, limit },
      'session_history',
    );
    if (!current() || conversation_id !== this.#port.target().conversation_id || window.cut.conversation_id !== conversation_id) throw Error('History source changed.');
    const { entries = [], deferred_entries = [], next_cursor } = window.page;
    const cursors = [...entries.map(row => row.cursor), ...deferred_entries.map(row => row.offset)];
    const end = beforeCursor == null ? BigInt(window.cut.transcript) + 1n : BigInt(beforeCursor);
    if (cursors.length > limit || new Set(cursors).size !== cursors.length
      || cursors.some(cursor => BigInt(cursor) >= end || BigInt(cursor) > BigInt(window.cut.transcript))
      || (next_cursor != null && BigInt(next_cursor) >= end)) throw Error('Invalid history page range.');
    return window.page;
  }

  get deliveryAccess(): boolean {
    return this.#port.client().capabilities?.delivery_access === true;
  }

  /** One bounded page of committed deliveries, by the same transcript paging. */
  async deliveryPage(before?: RuntimeClientTranscriptCursor,capturedCut?:import('../../../protocol/app-server/v108.ts').CheckpointReadCut): Promise<DeliveryPage> {
    const cut=capturedCut??this.#port.checkpoint()?.read_cut,epoch=this.#port.epoch();
    if(!cut)throw new Error('Load a native checkpoint first.');
    const offset=before==null?0:Number(BigInt(before));if(!Number.isSafeInteger(offset)||offset<0)throw new Error('Native delivery history coordinate is unavailable.');
    const {page}=await this.#port.call('session/tracePage',{...this.#port.history(),cut,domain:'transcript.entries',offset,limit:32},'checkpoint_page');
    if(this.#port.released()||epoch!==this.#port.epoch()||readEvidence(page.read_cut)!==readEvidence(cut)||page.domain!=='transcript.entries'||page.items.length>32)throw new Error('Native delivery history cut changed.');
    const descriptors=page.items.flatMap(item=>{const value=messageDescriptor(item.value);return value?[value]:[];});
    if(before==null&&readEvidence(this.#port.checkpoint()!.read_cut)===readEvidence(cut))descriptors.push(...this.#port.state().messageDescriptors??[]);
    const result: DeliveryPage = { records: [], cut, collections: [], next: page.next_offset == null ? undefined : String(page.next_offset) };
    const covered = new Set(descriptors.filter(row => row.deliveries && row.identity != null).map(row => row.identity));
    for (const descriptor of descriptors) {
      if (descriptor.deliveries) appendDeliveryHead(result, descriptor.deliveries, cut.conversation_id);
    }
    for (const row of page.items) {
      const value = row.value as import('../protocol/app-server.ts').RuntimeClientTranscriptEntry | null;
      if (!value?.item || (value.item.type === 'message' && covered.has(value.item.message.id))) continue;
      appendTranscriptDeliveries(result, value.item, cut.conversation_id);
    }
    const unique = new Map(result.records.map(record => [deliveryItemKey(record), record]));
    return { ...result, records: [...unique.values()] };
  }
  async deliveryCollection(collection:NonNullable<DeliveryPage['collections']>[number]):Promise<DeliveryPage>{
    const {head,cut}=collection,epoch=this.#port.epoch();if(head.next_offset==null)throw new Error('Delivery collection is complete.');
    const {page}=await this.#port.call('session/tracePage',{...this.#port.history(),cut,domain:head.domain,offset:head.next_offset,limit:8},'checkpoint_page');
    if(this.#port.released()||epoch!==this.#port.epoch())throw new Error('Native delivery view changed.');const next=nativeDeliveryPage(head,page,cut,head.next_offset);
    const result: DeliveryPage = { cut, records: [], collections: [] };
    appendDeliveryHead(result, next, cut.conversation_id);
    return result;
  }
  async deliveryMetadata(record:DeliveryRecord,current:()=>boolean):Promise<SessionFileReference>{
    if(record.file)return record.file;const selected=record.metadata,epoch=this.#port.epoch();
    if(!selected||record.conversationId!==this.#port.target().conversation_id||selected.cut.conversation_id!==record.conversationId)throw new Error('Native delivery metadata source is unavailable.');
    const owned=()=>current()&&!this.#port.released()&&epoch===this.#port.epoch();
    return readOriginalDeliveryMetadata(selected.item,selected.cut,async offset=>(await this.#port.call('session/traceValueRead',{...this.#port.history(),cut:selected.cut,domain:selected.item.metadata_domain,item_offset:0,path:[],offset,max_bytes:65536},'checkpoint_value_chunk')).chunk,owned);
  }

  /**
   * Inline original bytes of one committed delivery through
   * this attachment. Native authority resolves the address every time; no
   * model request, Agent, or Tool execution starts. Aborting `signal`
   * cancels this exact native request on the server; the call then settles
   * with the server's terminal outcome (bytes only if publication won).
   */
  async readDelivery(
    record: Pick<DeliveryRecord, "conversationId" | "locator" | "index" | "file">,
    signal: AbortSignal = new AbortController().signal,
  ): Promise<{ file: SessionFileReference; data: string }> {
    if(record.conversationId!==this.#port.target().conversation_id)throw new Error('Native delivery locator source changed.');
    const target = this.#port.target(), epoch = this.#port.epoch();
    const { file, data } = await this.#port.client().callDelivery(
      "delivery/read",
      { target, locator: record.locator, delivery_index: record.index },
      "session_file_bytes",
      signal,
    );
    if (this.#port.released() || this.#port.serverClosed() || epoch !== this.#port.epoch() || !sameTarget(target, this.#port.target())) {
      throw new Error("Native delivery attachment changed.");
    }
    if (record.file && deliveryFileKey(record.file) !== deliveryFileKey(file)) {
      throw new Error("Native delivery file identity changed.");
    }
    return { file, data };
  }

  /** Bind every Save read, including the final probe, to this exact attachment and committed item. */
  deliveryRanges(record: DeliveryRecord): DeliveryRangeReader {
    const target = this.#port.target(), epoch = this.#port.epoch(), client = this.#port.client();
    if (!record.file || record.conversationId !== target.conversation_id) {
      throw new Error("Native delivery locator source changed.");
    }
    const selected = deliveryFileKey(record.file);
    const locator = { ...record.locator }, delivery_index = record.index;
    const check = () => {
      if (this.#port.released() || this.#port.serverClosed() || epoch !== this.#port.epoch() ||
          client !== this.#port.client() || !sameTarget(target, this.#port.target())) {
        throw new Error("Native delivery attachment changed.");
      }
    };
    return async (offset, length, signal) => {
      signal.throwIfAborted();
      check();
      const page = await client.callDelivery(
        "delivery/range", { target, agent_id: null, locator, delivery_index, offset, length },
        "session_file_range", signal,
      );
      signal.throwIfAborted();
      check();
      if (deliveryFileKey(page.file) !== selected) throw new Error("Native delivery file identity changed.");
      return page;
    };
  }

  /**
   * The verified server-side path and leaf identity of one delivery.
   * Aborting `signal` cancels the native request (see `readDelivery`).
   */
  async locateDelivery(
    record: Pick<DeliveryRecord, "conversationId" | "locator" | "index">,
    signal: AbortSignal = new AbortController().signal,
  ): Promise<DeliveryLocation> {
    if(record.conversationId!==this.#port.target().conversation_id)throw new Error('Native delivery locator source changed.');
    const { file, path, device, inode } = await this.#port.client().callDelivery(
      "delivery/locate",
      { target: this.#port.target(), locator: record.locator, delivery_index: record.index },
      "session_file_location",
      signal,
    );
    return { file, path, device, inode };
  }

  async observeAgent(agentId: string, after: import('../../../protocol/app-server/v108.ts').AgentObservationCursor | undefined, signal: AbortSignal) {
    const epoch = this.#port.epoch();
    const result = await this.#port.client().observe({ target: this.#port.target(), agent_id: agentId, after: after ?? null }, signal);
    if (this.#port.released() || epoch !== this.#port.epoch() || signal.aborted) throw new Error('Child observation view was replaced.');
    return result.observation;
  }
  async readOccupancyModel(offset: number, capturedCut?: import('../../../protocol/app-server/v108.ts').CheckpointReadCut) {
    const occupancy = this.#port.state().context.occupancy, domain = occupancy?.model_source;
    const cut = capturedCut ?? this.#port.checkpoint()?.read_cut, epoch = this.#port.epoch(), target = this.#port.target();
    if (!occupancy?.model_deferred || !domain || !cut || !Number.isSafeInteger(offset) || offset < 0)
      throw new Error('Original context model source unavailable.');
    const {chunk} = await this.#port.call('session/traceValueRead', {
      ...this.#port.history(), cut, domain, item_offset:0, path:[], offset, max_bytes:65_536,
    }, 'checkpoint_value_chunk');
    if (this.#port.released() || epoch !== this.#port.epoch() || !sameTarget(target,this.#port.target())
      || this.#port.state().context.occupancy?.model_source !== domain || readEvidence(chunk.cut) !== readEvidence(cut)
      || chunk.domain !== domain || chunk.item_offset !== 0 || chunk.path.length !== 0
      || chunk.offset !== offset || chunk.representation !== 'canonical_json_v1')
      throw new Error('Original context model view was replaced.');
    const encoded = chunk.bytes_base64;
    if (encoded.length > 87_384 || encoded.length % 4 !== 0
      || encoded.length / 4 * 3 - (encoded.endsWith('==') ? 2 : encoded.endsWith('=') ? 1 : 0) > 65_536)
      throw new Error('Encoded native range exceeds the decoded byte bound.');
    const bytes = Buffer.from(encoded,'base64'), end = offset + bytes.length;
    if (!Number.isSafeInteger(chunk.readable_end) || !Number.isSafeInteger(end) || end > chunk.readable_end
      || bytes.length > 65_536 || offset < chunk.readable_end && bytes.length === 0
      || (chunk.next_offset ?? null) !== (end < chunk.readable_end ? end : null))
      throw new Error('Original context model range did not advance exactly.');
    return {bytes,next:chunk.next_offset ?? undefined,end:chunk.readable_end,cut};
  }
  async readContent(content_ref: import('../../../protocol/app-server/v108.ts').ContentRef, offset: number,
    agentId?: string, cut = this.#port.checkpoint()?.read_cut) {
    const epoch = this.#port.epoch(), range = { content_ref, offset, max_bytes: 65_536 };
    const live = agentId != null || content_ref.source.type === 'live_publication_prefix';
    if (!live && !cut) throw Error('Original content source is unavailable.');
    const { chunk } = live
      ? await this.#port.call('conversation/contentRead', { target: this.#port.target(), agent_id: agentId ?? null, ...range }, 'content_chunk')
      : await this.#port.call('session/traceContentRead', { ...this.#port.history(), cut: cut!, ...range }, 'content_chunk');
    if (this.#port.released() || epoch !== this.#port.epoch()) throw new Error('Content view was replaced.');
    return chunk;
  }

  async agentTranscriptPage(
    agentId: AgentId,
    before?: RuntimeClientTranscriptCursor,
  ): Promise<RuntimeClientTranscriptPage | undefined> {
    if (this.#port.released() || this.#port.serverClosed()) return undefined;
    const epoch = this.#port.epoch();
    const target = this.#port.target();
    try {
      const result = await this.#port.call("agent/transcript", {
        target, agent_id: agentId, at: before == null ? { type: "latest" } : { type: "older", before, cut: null },
        limit: TRANSCRIPT_PROJECTION_PAGE_LIMIT,
      }, "transcript_window");
      if (epoch !== this.#port.epoch() || !sameTarget(target, this.#port.target())) return undefined;
      return result.window.page;
    } catch (error) {
      if (epoch !== this.#port.epoch() || !sameTarget(target, this.#port.target())) return undefined;
      throw error;
    }
  }

  /** Reads one bounded page of historical fork/branch boundaries. */
  async boundaries(
    offset = 0,
    limit = SESSION_PROJECTION_PAGE_LIMIT,
  ): Promise<BoundaryPage> {
    const page = await this.#port.call(
      "session/boundaries",
      { target: this.#port.target(), offset, limit },
      "boundaries",
    );
    return {
      surfaceRevision: page.surface_revision,
      boundaries: page.boundaries,
      nextOffset: page.next_offset ?? undefined,
    };
  }

  domainReader(agent_id: string | null = null): DomainReader {
    const epoch = this.#port.epoch(), target = this.#port.target();
    return {current:()=>!this.#port.released() && !this.#port.serverClosed() && epoch===this.#port.epoch(),
      page:async(page,offset)=>(await this.#port.call('conversation/checkpointPage',{target,agent_id,cut:page.read_cut,domain:page.domain,offset,limit:32},'checkpoint_page')).page,
      value:async(page,item,offset)=>(await this.#port.call('conversation/checkpointValueRead',{target,agent_id,cut:page.read_cut,domain:page.domain,item_offset:Number(item.offset),path:[],offset,max_bytes:65536},'checkpoint_value_chunk')).chunk};
  }

  originalItem(page: CheckpointPage, item: CheckpointPage['items'][number]) {
    return domainOriginalValue<unknown>({ ...page, items: [item], next_offset: null }, this.domainReader());
  }

  async effectiveTools(agentId?: string) {
    const observation = agentId ? await this.observeAgent(agentId, undefined, new AbortController().signal) : undefined;
    if (observation && (observation.type !== 'checkpoint' || observation.agent_id !== agentId)) throw new Error('No matching frozen Agent observation.');
    const checkpoint = observation ? observation.checkpoint : this.#port.checkpoint();
    if (!checkpoint) throw new Error('No frozen Agent checkpoint available.');
    const reader = this.domainReader(agentId ?? null);
    const cut = checkpoint.read_cut;
    const domain = 'resources.inspection.main';
    const { page } = await this.#port.call('conversation/checkpointPage', {
      target: this.#port.target(), agent_id: agentId ?? null, cut, domain, offset: 0, limit: 1,
    }, 'checkpoint_page');
    if (!reader.current() || page.domain !== domain || readEvidence(page.read_cut) !== readEvidence(cut)) throw new Error('Agent observation changed.');
    const read = page.items[0]?.deferred ? domainOriginalValue : domainValue;
    const inspection = await read<import('../../../protocol/app-server/v108.ts').AgentInspection | null>(page, reader);
    return { inspection, mode: checkpoint.snapshot.effective_approval_mode, activation: observation?.activation_id };
  }
  async observationPage(domain:string,offset=0,from?:CheckpointPage|CheckpointReadCut,owned:()=>boolean=()=>true,limit=32) {
    const source=this.observationCollections.find(row=>row.frontier.domain===domain),inspection=source?.inspection;
    const previous=from && 'read_cut' in from ? from : undefined;
    const selectedCut=from && 'read_cut' in from ? from.read_cut : from;
    const cut=selectedCut??source?.cut??this.#port.checkpoint()?.read_cut,epoch=this.#port.epoch(),target=this.#port.target();
    if(!cut||!owned()||!Number.isSafeInteger(offset)||offset<0||previous&&previous.domain!==domain)throw new Error('Invalid observation page ownership.');
    const range = { cut, domain, offset, limit };
    const { page } = committedDomain(domain)
      ? await this.#port.call('session/tracePage', { ...this.#port.history(), ...range }, 'checkpoint_page')
      : await this.#port.call('conversation/checkpointPage', { target, agent_id: null, ...range }, 'checkpoint_page');
    if(this.#port.released()||this.#port.serverClosed()||epoch!==this.#port.epoch()||!owned()||inspection&&this.#currentTraceInspection()!==inspection||page.domain!==domain||page.cursor!==cut.revision||readEvidence(page.read_cut)!==readEvidence(cut)||page.items.length>limit)throw new Error('Observation page was replaced.');
    const selected=this.#currentTraceInspection(),content=selected?.head?.content;
    if(inspection&&selected&&source&&/^messages\..+\.(?:blocks|tools)$/.test(domain)){
      validateCanonicalInspectionPage(page,offset,source.frontier.total,previous?.domain===domain&&previous.next_offset===String(offset)||source.frontier.next_offset===String(offset));selected.collection=page;
    }
    if(inspection&&selected&&content?.type==='compaction'&&domain===content.page.domain){
      let after=BigInt(offset);
      if(page.total!==content.page.total)throw Error('Compaction Call frontier changed.');
      const calls=page.items.map(item=>{
        const call=traceCompactionCall(item.value,domain,after);
        if(item.body_complete!==true||item.offset!==call.started_sequence||item.identity!==call.call_id)throw Error('Compaction Call identity changed.');
        after=BigInt(call.started_sequence);
        return call;
      });
      if(page.next_offset!=null&&(!calls.length||page.next_offset!==String(after)))throw Error('Compaction Call page failed to advance.');
      selected.compactionCalls=calls;
    }
    if(inspection&&selected?.page&&content?.type==='messages'&&domain===content.page.domain){
      const next=BigInt(offset)+BigInt(page.items.length),total=BigInt(content.page.total);
      if(page.total!==content.page.total||next>total||page.items.some((item,index)=>item.offset!==String(BigInt(offset)+BigInt(index)))
        ||(page.next_offset??null)!==(next<total?String(next):null)||next<total&&!page.items.length)throw new Error('Original Trace message page failed to advance.');
      selected.collection=undefined;selected.messages=page.items.map(item=>traceInspectionMessage(item.value));
    }
    return page;
  }
  async observationValue(page:import('../../../protocol/app-server/v108.ts').CheckpointPage,itemOffset:number,path:string[],offset:number,owned:()=>boolean=()=>true,expectedEnd?:number) {
    if(/^messages\..+\.(?:blocks|tools)$/.test(page.domain))throw new Error('Canonical source bytes use their advertised content references.');
    if(!Number.isSafeInteger(itemOffset)||itemOffset<0||!page.items.some(item=>item.offset===String(itemOffset)))throw new Error('Invalid selected observation range.');
    const epoch=this.#port.epoch(),target=this.#port.target(),current=()=>!this.#port.released()&&!this.#port.serverClosed()&&epoch===this.#port.epoch()&&owned();
    validateObservationCut(page.read_cut,target.conversation_id,null,page.cursor);
    const field = { domain: page.domain, item_offset: itemOffset, path };
    const range = await readTraceSelectedWindow(field, page.read_cut, offset, async at => {
      const params = { cut: page.read_cut, ...field, offset: at, max_bytes: 65_536 };
      const { chunk } = committedDomain(page.domain)
        ? await this.#port.call('session/traceValueRead', { ...this.#port.history(), ...params }, 'checkpoint_value_chunk')
        : await this.#port.call('conversation/checkpointValueRead', { target, agent_id: null, ...params }, 'checkpoint_value_chunk');
      return chunk;
    }, current, expectedEnd);
    return {...range,end:range.readable_end};
  }
  async checkpointPage(domain: string, offset=0, previous?: import('../../../protocol/app-server/v108.ts').CheckpointPage) {
    const cut=previous?.read_cut ?? this.#port.checkpoint()?.read_cut;
    if (!cut) throw new Error('Load a checkpoint first.');
    const page=(await this.#port.call('conversation/checkpointPage',{target:this.#port.target(),agent_id:null,cut,domain,offset,limit:32},'checkpoint_page')).page;
    return {page,items:await domainItems<unknown>(page,this.domainReader())};
  }
  async interactionValue(interaction: InteractionRef, itemOffset: number, page: import('../../../protocol/app-server/v108.ts').CheckpointPage | undefined, offset: number, path: string[] = []) {
    const hasIdentity=this.#port.state().pendingInteractions.some(value=>value.interaction.conversation_id===interaction.conversation_id && value.interaction.interaction_id===interaction.interaction_id && !('request' in value) && Number(value.source_offset)===itemOffset)
      || page?.items.some(value=>{const header=value.value as import('../../../protocol/app-server/v108.ts').RuntimeClientInteractionHeader | null;return Number(value.offset)===itemOffset && Number(header?.source_offset)===itemOffset && header?.interaction?.conversation_id===interaction.conversation_id && header.interaction.interaction_id===interaction.interaction_id;});
    if(!Number.isSafeInteger(itemOffset) || itemOffset<0 || !hasIdentity) throw new Error('Interaction view no longer owns this identity.');
    const cut=page?.read_cut ?? this.#port.checkpoint()?.read_cut;
    if(!cut) throw new Error('Load the native checkpoint first.');
    const epoch=this.#port.epoch(), target=this.#port.target();
    const {chunk}=await this.#port.call('conversation/checkpointValueRead',{target,agent_id:null,cut,domain:'pending_interactions',item_offset:itemOffset,path,offset,max_bytes:65536},'checkpoint_value_chunk');
    if(this.#port.released() || epoch!==this.#port.epoch() || !sameTarget(target,this.#port.target()) || checkpointReadCutKey(chunk.cut)!==checkpointReadCutKey(cut) || chunk.domain!=='pending_interactions' || chunk.item_offset!==itemOffset || chunk.offset!==offset || JSON.stringify(chunk.path)!==JSON.stringify(path)) throw new Error('Interaction body read authority changed.');
    return chunk;
  }
  async capabilitiesPage(): Promise<import('../../../protocol/app-server/v108.ts').CheckpointPage> {
    const target = this.#port.target();
    const { page } = await this.#port.call('resources/read', { target }, 'domain_page');
    if (this.#port.target() !== target) throw new Error('Capability observation was replaced.');
    return page;
  }

  /** Read provenance for the qualified Skills visible in this resource generation. */
  async pluginSkillOrigins(names: Set<string>, revision: string) {
    const reader = this.domainReader();
    const current = await this.capabilitiesPage();
    const head = await reader.page({ ...current, domain: 'resources' }, 0);
    const header = head.items[0]?.value as { revision?: string } | null;
    if (header?.revision !== revision || checkpointReadCutKey(current.read_cut) !== checkpointReadCutKey(head.read_cut)) throw new Error('Skill resource generation changed.');
    const domain = 'resources.inspection.skills';
    const origins: import('../../../protocol/app-server/v108.ts').SkillProvenance[] = [];
    let offset = 0;
    while (names.size) {
      const page = await reader.page({ ...head, domain }, offset);
      if (!reader.current() || page.domain !== domain || checkpointReadCutKey(page.read_cut) !== checkpointReadCutKey(head.read_cut)) throw new Error('Skill provenance observation was replaced.');
      for (const row of await domainItems<typeof origins[number]>(page, reader)) {
        if (row && names.delete(row.name) && row.plugin) origins.push(row);
      }
      if (page.next_offset == null) break;
      const next = Number(page.next_offset);
      if (!Number.isSafeInteger(next) || next <= offset) throw new Error('Skill provenance page did not advance.');
      offset = next;
    }
    return origins;
  }

  async projections(after = "0") {
    const epoch = this.#port.epoch(), target = this.#port.target();
    const {page} = await this.#port.call("session/projections", { target, after, limit:16 }, "projections");
    if (this.#port.released() || this.#port.serverClosed() || epoch !== this.#port.epoch() || !sameTarget(target, this.#port.target())) throw Error('Projection history owner was replaced.');
    if (page.records.length > 16 || page.records.some((head,index) => BigInt(head.activation_id) <= BigInt(after)
      || index > 0 && BigInt(head.activation_id) <= BigInt(page.records[index-1]!.activation_id))) throw Error('Projection history page did not advance.');
    this.#projectionHistory = { epoch, target, records: page.records };
    return page;
  }
}
