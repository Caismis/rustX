import { positiveSeconds } from '../../../protocol/app-server/seconds.ts';
import { traceFieldKey } from '../../../protocol/app-server/trace-identity.ts';
import { attemptIdentityField, attemptIdentitySourceKey } from '../../../protocol/app-server/attempt-identity.ts';
import { contentRefKey } from '../../../protocol/app-server/content-identity.ts';
import { liveContinuations, liveDomains, liveItemLabel, validateLivePage } from '../../../protocol/app-server/live-continuation.ts';
import { open, unlink } from 'node:fs/promises';
import { streamOriginal, type ByteReader } from '../../../protocol/app-server/stream-original.ts';
import { ContentCache } from '../../../protocol/app-server/content-cache.ts';
import { compactDiagnostic } from '../diagnostic-text.ts';
import { materializeSource } from '../../../protocol/app-server/source-observation.ts';
import { schedules } from './schedules.ts';
import { ToolSettings } from './tool-settings.ts';
import { effectiveTools } from './effective-tools.ts';
import { editSourcePolicy, sourcePolicyUsage } from './source-policy.ts';
import { isAttemptActive } from "../presentation/state.ts";
import { archiveDestination } from "../app-server/archive.ts";
import { renderRepairInspection, type SourceRepairObservation } from "../presentation/source-repairs.ts";
/**
 * The command/input dispatcher.
 *
 * ```text
 * editor submission
 *   -> parseCommandLine
 *        |
 *        +-- a command  -> render projection state, or invoke ONE canonical
 *        |                 Runtime Client operation
 *        +-- plain text -> submit_inbound
 * ```
 *
 * The dispatcher produces *typed presentation intents* — an inspection view,
 * transient feedback, an overlay to open, or a quit request — rather than
 * touching the terminal itself. That keeps it testable without a real
 * terminal and keeps Pi at the outermost layer.
 *
 * What it must never do: read `rustx.toml`, resolve a credential, execute a
 * tool, read a `SKILL.md`, compose an Agent Status, drain a mailbox, or reach
 * a provider. Every one of those is Rust-owned, and several are reachable
 * only through operations this file calls.
 */

import type { AppServerHost } from "../app-server/host.ts";
import type { AppServerSession } from "../app-server/session.ts";
import { capabilitySummary, describeConfiguredAuxiliaryModel, describeConfiguredAuxiliaryProfile, describeProfile, sessionLabel } from "../presentation/selectors.ts";
import { isTodoComposed, selectTodos } from "../presentation/todos.ts";
import type { PresentationState } from "../presentation/state.ts";
import { renderTodoInspection, deferredTodoRecords } from "../ui/components/todos.ts";
import { parseCommandLine } from "./registry.ts";
import { expandPreference, failure, focusTransition, inspect, reasoningPreference, transient, usage, type CommandOutcome } from "./outcome.ts";
import { goalSummary, renderDebug, renderHelp, renderModel, renderSettings, renderSkills, renderStatus, renderTools, type DebugDiagnostics } from "./presentation.ts";
import type { CatalogModelView, SessionModelConfig, SessionSettings, SessionUserMessageBoundaryObservation } from "../protocol/app-server.ts";

const AUXILIARY_USAGE =
  "usage: /model auxiliary clear | follow | set <provider/model> | profile lowest | profile model_default | profile set <id> | profile clear";

/** Native model identity (ModelId): nonempty segments without whitespace. */
function isNativeModelId(value: string): boolean {
  return value.length > 0 && value.split("/").every((segment) => segment.length > 0) && !/\p{White_Space}/u.test(value);
}

export interface DispatcherContext {
  /** The connection and its durable Session catalog. */
  host: AppServerHost;
  /** The Session currently in focus. */
  session: AppServerSession | undefined;
  /** `thread/start` inputs for Sessions this client creates. */
  sessionSettings: SessionSettings;
  /** Bounded diagnostics the UI owns, surfaced by `/debug`. */
  diagnostics: () => DebugDiagnostics;
}

const NO_CURRENT_WORKSPACE = 'No Session is focused, so there is no current Workspace. Name one with /settings workspace "<path>" repairs.';

export class CommandDispatcher {
  readonly #occupancyCuts = new WeakMap<AppServerSession, {domain:string;cut:import('../../../protocol/app-server/v96.ts').CheckpointReadCut}>();
  readonly #attemptCuts=new WeakMap<AppServerSession,{identity:string;cut:import('../../../protocol/app-server/v96.ts').CheckpointReadCut}>();
  #inspectionView = {};
  #livePage?: { page: import('../../../protocol/app-server/v96.ts').CheckpointPage; view: object; offset: number };
  readonly #observationPages = new WeakMap<AppServerSession, import('../../../protocol/app-server/v96.ts').CheckpointPage>();
  readonly #agentPages = new WeakMap<AppServerSession, import('../../../protocol/app-server/v96.ts').CheckpointPage>();
  #toolSettings = new ToolSettings();
  #jobRead?: object;
  readonly #jobPages = new WeakMap<AppServerSession, { activeOnly: boolean; cursor: string }>();
  #context: DispatcherContext;
  // A retained command is one submission until its response is classified.
  // Other controls and commands (including on a replacement attachment) remain usable.
  readonly #agentMessageSubmissions = new WeakSet<AppServerSession>();
  readonly #observationReads = new WeakMap<AppServerSession,object>();
  readonly #contentDecoders = new WeakMap<AppServerSession, { identity: string; end: number; extent?:number; representation?:string;view?:object; decoder: InstanceType<typeof TextDecoder> }>();
  readonly #contentCaches = new WeakMap<AppServerSession, ContentCache>();

  constructor(context: DispatcherContext) {
    this.#context = context;
  }

  /**
   * Rebinds admission routing after the visible Session changed.
   *
   * This only affects invocations admitted after the rebind. Every public
   * operation captures the attachment at its start and passes that exact
   * attachment through all awaited phases, so an admitted command cannot
   * retarget a newer attachment.
   */
  setHost(host: AppServerHost): void {
    if (this.#context.host !== host) this.#toolSettings = new ToolSettings();
    this.#context.host = host;
  }

  setSession(session: AppServerSession | undefined): void {
    if (this.#context.session !== session) {
      this.#inspectionView = {};
      this.#livePage = undefined;
    }
    this.#context.session = session;
  }

  /**
   * Handles one editor submission.
   *
   * Plain text is always an ordinary inbound message. Questionnaire answers
   * are sent only by the focused questionnaire surface, which constructs the
   * typed whole-questionnaire response.
   */
  async submit(line: string): Promise<CommandOutcome> {
    const globalCommand = parseCommandLine(line);
    if (globalCommand?.name === "/plugins") return globalCommand.argument ? usage("/plugins") : { kind: "plugins" };
    if (globalCommand?.name === '/schedules') {
      const { host, session } = this.#context;
      const view = this.#inspectionView;
      try {
        return await schedules(host, session, globalCommand.argument, () => this.#context.host === host && this.#inspectionView === view);
      } catch (error) { return failure(error); }
    }
    if (globalCommand?.name === "/settings") {
      try { return await this.#settings(globalCommand.argument); } catch (error) { return failure(error); }
    }
    const session = this.#context.session;
    if (session === undefined) return transient("info", "choose a Session before submitting commands");
    const command = parseCommandLine(line);
    if (command === undefined) {
      const text = line.trim();
      if (text.length === 0) {
        return { kind: "none" };
      }
      try {
        if (isAttemptActive(session.state)) await session.steer([{ type: "text", text }]);
        else await session.submitInbound([{ type: "text", text }]);
        return { kind: "none" };
      } catch (error) {
        return failure(error);
      }
    }
    return this.#dispatch(session, command.name, command.argument);
  }

  async #dispatch(
    session: AppServerSession,
    name: string,
    argument: string,
  ): Promise<CommandOutcome> {
    const state = session.state;
    const view = this.#inspectionView;
    const readCurrent = () => this.#context.session === session && this.#inspectionView === view;

    try {
      switch (name) {
        case "/export": {
          const destination = archiveDestination(session.sessionId, argument);
          const path = await this.#context.host.exportSession(session.sessionId, destination);
          return { kind: "transient", level: "info", text: `Session archive saved to ${path}` };
        }
        case "/help":
          return inspect("Help", renderHelp());
        case '/live': {
          const match = /^(blocks|calls) (\d+)(?: (\d+) (\d+) (\d+))?$/.exec(argument);
          if (!match) return usage('/live <blocks|calls> <page-offset> [item field byte-offset]');
          const [, kind, start, item, field, at] = match;
          const domain = kind === 'calls' ? liveDomains.calls : liveDomains.blocks;
          const checkpoint = session.checkpoint, offset = Number(start);
          const frontier = liveContinuations(checkpoint?.collections ?? []).find(row => row.domain === domain);
          if (!checkpoint || !frontier || !session.state.attempt || offset < Number(frontier.next_offset)) throw Error('Live continuation expired.');
          const operation = {};
          this.#observationReads.set(session, operation);
          const current = () => readCurrent() && this.#observationReads.get(session) === operation && session.checkpoint?.read_cut === checkpoint.read_cut;
          if (item != null) {
            const selected = this.#livePage;
            const binding = selected?.page.items.find(row => row.offset === item)?.content[Number(field)];
            if (!selected || selected.view !== view || selected.offset !== offset || selected.page.domain !== domain ||
                selected.page.read_cut !== checkpoint.read_cut || !binding) throw Error('Open this live page again.');
            const identity = contentRefKey(binding.content_ref), prior = this.#contentDecoders.get(session);
            const position = Number(at);
            if (position && (prior?.identity !== identity || prior.view !== view || prior.end !== position)) throw Error('Read live bytes in order.');
            const cache = new ContentCache((ref, from) => session.readContent(ref, from));
            const range = await cache.read(binding.content_ref, position, current);
            if (!current()) throw Error('Live continuation expired.');
            const decoder = position ? prior!.decoder : new TextDecoder();
            const text = decoder.decode(range.bytes, { stream: range.next != null });
            this.#contentDecoders.set(session, { identity, view, decoder, end: position + range.bytes.length });
            return inspect('Live content', text + (range.next == null ? '' : `\n/live ${kind} ${offset} ${item} ${field} ${range.next}`));
          }
          const page = await session.observationPage(domain, offset, checkpoint.read_cut, current);
          validateLivePage(page, checkpoint.read_cut, frontier, offset);
          this.#livePage = { page: { ...page, read_cut: checkpoint.read_cut }, view, offset };
          const lines = page.items.flatMap(row => [`${row.offset}. ${liveItemLabel(row)}`,
            ...row.content.map((binding, index) => `  ${binding.path.join('.')} · ${binding.content_ref.representation} · /live ${kind} ${offset} ${row.offset} ${index} 0`)]);
          if (page.next_offset != null) lines.push(`/live ${kind} ${page.next_offset}`);
          return inspect(`Live ${kind} · ${page.total}`, lines.join('\n'));
        }
        case '/observation': {
          this.#observationReads.set(session,{});
          const [domain,rawOffset='0',...extra]=argument.trim().split(/\s+/);
          if(!domain)return inspect('Observation domains',session.observationCollections.map(({frontier})=>`${frontier.domain} · ${frontier.total} items · /observation ${frontier.domain}`).join('\n')+'\n'+(session.checkpoint?.snapshot.trace.records??[]).map(record=>`${record.id} · ${record.kind} · /observation trace ${record.id}`).join('\n')+'\n/observation <domain> [page-offset] reads one native bounded page.');
          if(domain==='trace'){
            if(rawOffset==='0'||extra.length)return usage('/observation trace <native-record-id>');
            const view=this.#inspectionView;
            const {head,page}=await session.inspectTrace(rawOffset,()=>view===this.#inspectionView&&this.#context.session===session);
            if(this.#context.session!==session)return {kind:'none'};
            this.#observationPages.set(session,page);
            const definition=head.content.type==='tool'?`\nTool definition: ${head.content.definition.type}.`:'';
            const messages=head.content.type==='messages'?`\n${head.content.page.total} original canonical messages · /observation ${head.content.page.domain}`:'';
            return inspect(`Trace · ${head.id}`,`${head.kind} · ${head.record.state}\n${head.record.preview?.text??''}${definition}${messages}\n/content lists the selected original fields; each read retains this native inspection cut.`);
          }
          const offset=Number(rawOffset),previous=offset?this.#observationPages.get(session):undefined;
          if(!Number.isSafeInteger(offset)||offset<0||offset&&previous?.domain!==domain)return usage('/observation <domain> [displayed-page-offset]');
          const view=this.#inspectionView,operation={};this.#observationReads.set(session,operation);
          const page=await session.observationPage(domain,offset,previous,()=>this.#context.session===session&&view===this.#inspectionView&&this.#observationReads.get(session)===operation);
          if(this.#context.session!==session||view!==this.#inspectionView||this.#observationReads.get(session)!==operation)return {kind:'none'};
          this.#observationPages.set(session,page);
          return inspect(`Observation · ${domain}`,page.items.map(item=>`${item.offset}. ${item.identity} · ${JSON.stringify(item.value)}${item.deferred?' · deferred content':''}`).join('\n')+(page.next_offset==null?'\nEnd of page domain.':`\n/observation ${domain} ${page.next_offset} reads the next bounded page.`)+(/^messages\..+\.(?:blocks|tools)$/.test(domain)?'\n/content lists the exact advertised original byte references.':'\n/observation-value <item-offset> <byte-offset> [path-json] reads selected source bytes.'));
        }
        case '/observation-value': {
          const match=/^(\d+)\s+(\d+)(?:\s+(.+))?$/.exec(argument.trim()),page=this.#observationPages.get(session);
          if(!match||!page)return usage('/observation-value <displayed-item-offset> <byte-offset> [path-json]');
          const itemOffset=Number(match[1]),offset=Number(match[2]);
          const path:unknown=match[3]?JSON.parse(match[3]):[];
          if(!Array.isArray(path)||path.length>32||path.some(part=>typeof part!=='string'))return usage('/observation-value <displayed-item-offset> <byte-offset> [path-json]');
          const identity=`observation:${JSON.stringify(page.read_cut)}:${page.domain}:${itemOffset}:${JSON.stringify(path)}`,prior=this.#contentDecoders.get(session),view=this.#inspectionView,operation={};
          if(offset&&(!prior||prior.identity!==identity||prior.view!==view||prior.end!==offset||prior.extent==null))throw new Error('Read the selected observation from byte zero first.');
          this.#observationReads.set(session,operation);
          const current=()=>this.#context.session===session&&this.#inspectionView===view&&this.#observationPages.get(session)===page&&this.#observationReads.get(session)===operation;
          const range=await session.observationValue(page,itemOffset,path,offset,current,offset?prior?.extent:undefined);
          if(!current())throw new Error('Observation viewport was replaced.');
          if(offset&&prior?.representation!==range.representation)throw new Error('Selected observation representation changed.');
          const decoder=offset&&prior?prior.decoder:new TextDecoder('utf-8', {ignoreBOM: true});
          const text=decoder.decode(range.bytes,{stream:range.next!==undefined});this.#contentDecoders.set(session,{identity,end:offset+range.bytes.length,extent:range.end,representation:range.representation,view,decoder});
          return inspect('Selected observation bytes',`${offset}–${offset+range.bytes.length} / ${range.end} bytes\n${text}\n${range.next===undefined?'End of selected value.':`/observation-value ${itemOffset} ${range.next} ${JSON.stringify(path)} reads the next byte range.`}`);
        }
        case '/context-model': {
          const view=this.#inspectionView,operation={};this.#observationReads.set(session,operation);
          const readCurrent=()=>this.#context.session===session&&this.#inspectionView===view&&this.#observationReads.get(session)===operation;
          const occupancy = session.state.context.occupancy;
          if (!occupancy) return inspect('Context model', 'No native context reading has been published.');
          if (!occupancy.model_deferred) {
            if (occupancy.model == null) throw new Error('Original context model unavailable.');
            return inspect('Context model', occupancy.model);
          }
          const offset = argument.trim() === '' ? 0 : Number(argument);
          if (!Number.isSafeInteger(offset) || offset < 0) return usage('/context-model [byte-offset]');
          const previous = this.#occupancyCuts.get(session), domain = occupancy.model_source;
          if (!domain || offset > 0 && previous?.domain !== domain) throw new Error('Load the original context model from byte zero first.');
          const range = await session.readOccupancyModel(offset, offset === 0 ? undefined : previous?.cut);
          if (!readCurrent() || session.state.context.occupancy?.model_source !== domain)
            throw new Error('Context model viewport was replaced.');
          this.#occupancyCuts.set(session,{domain,cut:range.cut});
          const identity=`occupancy:${domain}:${JSON.stringify(range.cut)}`, prior=this.#contentDecoders.get(session);
          const decoder=prior?.identity===identity && prior.end===offset ? prior.decoder : new TextDecoder('utf-8',{ignoreBOM:true});
          const text=decoder.decode(range.bytes,{stream:range.next!==undefined});
          this.#contentDecoders.set(session,{identity,end:offset+range.bytes.length,decoder});
          return inspect('Original context model bytes',`${offset}–${offset+range.bytes.length} / ${range.end} bytes\n${text}\n${range.next===undefined?'End of model field.':`/context-model ${range.next} reads the next byte range.`}`);
        }
        case "/content": {
          const view=this.#inspectionView,operation={};this.#observationReads.set(session,operation);
          const readCurrent=()=>this.#context.session===session&&this.#inspectionView===view&&this.#observationReads.get(session)===operation;
          const ranges = session.deferredContent;
          const nativeFields=session.deferredJournalFields,attemptFields=session.deferredAttemptIdentities,traceFields=session.deferredTraceFields,observationFields=session.observationContent;
          if (!argument) return inspect('Deferred content', [...ranges.map((binding, index) => `${index + 1}. ${binding.path.join('/')} · ${binding.content_ref.readable_end} bytes`),...nativeFields.map((field,index)=>`${ranges.length+index+1}. ${field.label} ${field.reference.sequence} · ${field.reference.encoded_bytes} bytes`),...attemptFields.map((field,index)=>`${ranges.length+nativeFields.length+index+1}. Turn owner identity · ${attemptIdentityField(field.source).encodedBytes} bytes`),...traceFields.map((field,index)=>`${ranges.length+nativeFields.length+attemptFields.length+index+1}. ${field.record} · ${field.source.field} · ${field.source.type==='value'?field.source.encoded_bytes:field.source.binding.content_ref.readable_end} bytes`),...observationFields.map((field,index)=>`${ranges.length+nativeFields.length+attemptFields.length+traceFields.length+index+1}. ${field.page.domain} · ${field.item}/${field.binding.path.join('/')} · ${field.binding.content_ref.readable_end} bytes`)].join('\n') + '\n/content <range-number> [byte-offset] reads one bounded range.\n/content <range-number> save <new-file> streams the original bytes.');
          const save = /^(\d+)\s+save\s+(.+)$/.exec(argument.trim());
          if (save) {
            const index = Number(save[1]) - 1, path = save[2]!;
            const ref = ranges[index]?.content_ref, journal = nativeFields[index - ranges.length];
            const attempt = attemptFields[index - ranges.length - nativeFields.length];
            const trace = traceFields[index - ranges.length - nativeFields.length - attemptFields.length];
            const observation = observationFields[index - ranges.length - nativeFields.length - attemptFields.length - traceFields.length];
            let read: ByteReader;
            if (ref) {
              const cache = new ContentCache((reference, at) => session.readContent(reference, at), 0);
              read = (at, current) => cache.read(ref, at, current);
            } else if (journal) read = at => session.readJournalField(journal.reference, at);
            else if (attempt) {
              let cut: Parameters<typeof session.readAttemptIdentity>[2];
              read = async at => {
                const range = await session.readAttemptIdentity(attempt.source, at, cut);
                cut = range.cut;
                return range;
              };
            } else if (trace) read = at => session.readTraceField(trace, at);
            else if (observation) read = at => session.readObservationContent(observation, at);
            else return usage('/content <range-number> save <new-file>');
            const file = await open(path, 'wx', 0o600);
            await streamOriginal(read, {
              write: bytes => file.writeFile(bytes), close: () => file.close(),
              abort: async () => { try { await file.close(); } finally { await unlink(path); } },
            }, () => readCurrent() && (!ref || session.deferredContent[index] != null && contentRefKey(session.deferredContent[index]!.content_ref) === contentRefKey(ref)));
            return { kind: 'transient', level: 'info', text: `Original content saved to ${path}` };
          }
          const [selected, start = '0'] = argument.trim().split(/\s+/), index = Number(selected) - 1, offset = Number(start);
          if (!Number.isSafeInteger(index) || index < 0 || !Number.isSafeInteger(offset) || offset < 0 || !ranges[index]&&!nativeFields[index-ranges.length]&&!attemptFields[index-ranges.length-nativeFields.length]&&!traceFields[index-ranges.length-nativeFields.length-attemptFields.length]&&!observationFields[index-ranges.length-nativeFields.length-attemptFields.length-traceFields.length]) return usage('/content <range-number> [byte-offset]');
          const nativeField=nativeFields[index-ranges.length];
          if(nativeField){
            const identity=`journal:${JSON.stringify(nativeField.reference)}`,range=await session.readJournalField(nativeField.reference,offset);
            if(!readCurrent() ||JSON.stringify(session.deferredJournalFields[index-ranges.length]?.reference)!==JSON.stringify(nativeField.reference))throw new Error('Native field view was replaced.');
            const prior=this.#contentDecoders.get(session),decoder=prior?.identity===identity&&prior.end===offset?prior.decoder:new TextDecoder('utf-8', {ignoreBOM: true});
            const text=decoder.decode(range.bytes,{stream:range.next!==undefined});this.#contentDecoders.set(session,{identity,end:offset+range.bytes.length,decoder});
            return inspect(nativeField.label + ' bytes',`${offset}–${offset+range.bytes.length} / ${nativeField.reference.encoded_bytes} bytes\n${text}\n${range.next===undefined?'End of native field.':`/content ${index+1} ${range.next} loads the next byte range.`}`);
          }
          const attemptField=attemptFields[index-ranges.length-nativeFields.length];
          if(attemptField){
            const identity=attemptIdentitySourceKey(attemptField.source),previous=this.#attemptCuts.get(session);
            if(offset>0&&previous?.identity!==identity)throw new Error('Read the original attempt identity from byte zero first.');
            const range=await session.readAttemptIdentity(attemptField.source,offset,offset===0?undefined:previous?.cut);
            const current=session.deferredAttemptIdentities[index-ranges.length-nativeFields.length];
            if(!readCurrent()||!current||attemptIdentitySourceKey(current.source)!==identity)throw new Error('Native owner identity view was replaced.');
            this.#attemptCuts.set(session,{identity,cut:range.cut});
            const decoderIdentity=`attempt:${identity}:${JSON.stringify(range.cut)}`,prior=this.#contentDecoders.get(session),decoder=prior?.identity===decoderIdentity&&prior.end===offset?prior.decoder:new TextDecoder('utf-8',{ignoreBOM:true});
            const text=decoder.decode(range.bytes,{stream:range.next!==undefined});this.#contentDecoders.set(session,{identity:decoderIdentity,end:offset+range.bytes.length,decoder});
            return inspect('Original attempt identity bytes',`${offset}–${offset+range.bytes.length} / ${range.end} bytes\n${text}\n${range.next===undefined?'End of original identity.':`/content ${index+1} ${range.next} loads the next byte range.`}`);
          }
          const traceField=traceFields[index-ranges.length-nativeFields.length-attemptFields.length];
          if(traceField){
            const identity=`trace:${traceFieldKey(traceField.source)}:${JSON.stringify(traceField.cut)}`;
            const range=await session.readTraceField(traceField,offset);
            if(!readCurrent())throw new Error('Trace field view was replaced.');
            const prior=this.#contentDecoders.get(session),decoder=prior?.identity===identity&&prior.end===offset?prior.decoder:new TextDecoder('utf-8',{ignoreBOM:true});
            const text=range.representation==='binary_bytes'?`Binary bytes (Base64)\n${Buffer.from(range.bytes).toString('base64')}`:decoder.decode(range.bytes,{stream:range.next!==undefined});
            this.#contentDecoders.set(session,{identity,end:offset+range.bytes.length,decoder});
            return inspect(`Original Trace ${traceField.source.field} bytes`,`${offset}–${offset+range.bytes.length} / ${range.end} bytes\n${text}\n${range.next===undefined?'End of original field.':`/content ${index+1} ${range.next} loads the next byte range.`}`);
          }
          const observationField=observationFields[index-ranges.length-nativeFields.length-attemptFields.length-traceFields.length];
          if(observationField){
            const identity=`observation-content:${contentRefKey(observationField.binding.content_ref)}:${JSON.stringify(observationField.cut)}`;
            const range=await session.readObservationContent(observationField,offset);
            if(!readCurrent())throw new Error('Original observation content view was replaced.');
            const prior=this.#contentDecoders.get(session),decoder=prior?.identity===identity&&prior.end===offset?prior.decoder:new TextDecoder('utf-8',{ignoreBOM:true});
            const text=range.representation==='binary_bytes'?`Binary bytes (Base64)\n${Buffer.from(range.bytes).toString('base64')}`:decoder.decode(range.bytes,{stream:range.next!==undefined});
            this.#contentDecoders.set(session,{identity,end:offset+range.bytes.length,decoder});
            return inspect('Original observation content bytes',`${offset}–${offset+range.bytes.length} / ${range.end} bytes\n${text}\n${range.next===undefined?'End of original content.':`/content ${index+1} ${range.next} loads the next byte range.`}`);
          }
          let cache = this.#contentCaches.get(session);
          if (!cache) { cache = new ContentCache((ref, at) => session.readContent(ref, at)); this.#contentCaches.set(session, cache); }
          const ref = ranges[index]!.content_ref, identity = contentRefKey(ref);
          const range = await cache.read(ref, offset, () => readCurrent() && session.deferredContent[index]!=null && contentRefKey(session.deferredContent[index]!.content_ref) === identity);
          if(!readCurrent())throw new Error('Content view was replaced.');
          let text: string;
          if (ref.representation === 'binary_bytes') {
            text = `Binary bytes (Base64)\n${Buffer.from(range.bytes).toString('base64')}`;
          } else {
            const prior = this.#contentDecoders.get(session);
            const decoder = prior?.identity === identity && prior.end === offset ? prior.decoder : new TextDecoder('utf-8', {ignoreBOM: true});
            text = decoder.decode(range.bytes, { stream: range.next !== undefined });
            this.#contentDecoders.set(session, { identity, end: offset + range.bytes.length, decoder });
          }
          return inspect('Deferred content bytes', `${offset}–${offset + range.bytes.length} / ${ref.readable_end} bytes\n${text}\n${range.next === undefined ? 'End of content.' : `/content ${index + 1} ${range.next} loads the next byte range.`}`);
        }
        case "/files":
          // One bounded native transcript page; older pages load on request.
          return { kind: "choose_delivery", page: await session.deliveryPage() };
        case "/model-position": {
          const values=argument.trim().split(/\s+/);
          if(values.length<2||values.length>3||values.some(value=>!/^\d+$/.test(value)))return usage('/model-position <binding-revision> <model-position> [profile-position]');
          const [revision,model,profile]=values;
          if(BigInt(revision!)>18446744073709551615n)return usage('/model-position <binding-revision> <model-position> [profile-position]');
          const modelPosition=Number(model),profilePosition=profile==null?null:Number(profile);
          if(!Number.isSafeInteger(modelPosition)||profilePosition!=null&&!Number.isSafeInteger(profilePosition))return usage('/model-position <binding-revision> <model-position> [profile-position]');
          const receipt=await session.modelSelect({binding_revision:revision!,model_position:modelPosition,profile_position:profilePosition});
          return transient('info',`Native catalog selection confirmed · settings revision ${receipt.settings_revision}; future attempts use its defaults.`);
        }
        case "/model":
          return await this.#model(session, state, argument);
        case "/new":
          return await this.newSession();
        case "/resume":
          return await this.#resume(argument);
        case "/session":
          return argument ? await this.#configuration(session, argument) : await this.#sessionInfo(session);
        case "/name":
          return await this.#name(session, argument);
        case "/fork":
          return await this.#fork(session);
        case "/tree":
          return await this.#tree(session);
        case "/tools": {
          if (!argument) return inspect("Tools", renderTools(state));
          const match = /^effective(?:\s+(\S+))?$/.exec(argument);
          if (!match) return usage('/tools effective [agent-id]');
          if (!match[1]) {
            const active = await session.configuration();
            if (!readCurrent()) return { kind: 'none' };
            return inspect('Effective Tools', effectiveTools(active.resources.main, 'Frozen · Root', active.approval_mode));
          }
          const frozen = await session.effectiveTools(match[1]);
          if (!readCurrent()) return { kind: 'none' };
          const owner = `Agent ${match[1]} · activation ${frozen.activation}`;
          return inspect('Effective Tools', effectiveTools(frozen.inspection, `Frozen · ${owner}`, frozen.mode));
        }
        case "/skills": {
          try { await session.ensurePluginSkillOrigins(true); }
          catch (error) { return inspect('Skills', `${renderSkills(session.state)}\nPlugin origins unavailable · ${compactDiagnostic(error)}`); }
          return inspect('Skills', renderSkills(session.state));
        }
        case "/todos":
          return inspect(
            "Todos",
            renderTodoInspection(selectTodos(state), isTodoComposed(state), deferredTodoRecords(session.checkpoint?.collections)),
          );
        case '/workflow-recovery': {
          const [startId,node,after='0',...extra]=argument.trim().split(/\s+/);
          if(!startId || extra.length || !/^(0|[1-9][0-9]*)$/.test(after) || BigInt(after)>18446744073709551615n)return usage('/workflow-recovery <start-id> [node-id] [after-effect-ordinal]');
          const host=this.#context.host,view=this.#inspectionView;
          const current=()=>this.#context.session===session && this.#context.host===host && this.#inspectionView===view;
          const metadata=node?undefined:(await host.client.call('session/read',{session_id:session.sessionId},'session')).session;
          if(!current())return {kind:'none'};
          const nodeId=node??session.nodeId??metadata?.active_node;if(!nodeId)return failure('Native Session node is unavailable.');
          const response=await host.client.call('workflow/scheduled/getRecovery',{session_id:session.sessionId,node_id:nodeId,start_id:startId,after_effect_ordinal:after,limit:20},'scheduled_workflow_recovery');
          if(!current())return {kind:'none'};
          const value=response.recovery;if(!value)return failure('Native scheduled Workflow is unavailable.');
          const state=value.start.state.type==='settled'?value.start.state.outcome.type:value.start.state.type;
          const nativeState=value.start.state;
          const diagnostic=nativeState.type==='accepted'?nativeState.waiting:nativeState.type==='settled' && 'reason' in nativeState.outcome?nativeState.outcome.reason:undefined;
          const lines=[`${startId} · ${state}`,`Session ${session.sessionId} · Node ${nodeId}`,value.capacity_blocked?'Native ownership still blocks capacity and Session deletion.':'Native ownership settled.',...(diagnostic?[diagnostic]:[]),...(value.start.cancellation_requested_at?['Cancellation requested; it is not settlement proof.']:[]),...(value.start.recovery_blocked?[value.start.recovery_blocked]:[]),...value.effects.map(effect=>`${effect.ordinal}. ${effect.node.node} · ${effect.owner.type} · ${effect.physical_settlement_proven?'native proof confirmed':'waiting for native proof'}${effect.diagnostic?` · ${effect.diagnostic}`:''}`),...(value.result==null?[]:[`Committed result:\n${JSON.stringify(value.result,null,2)}`]),...(value.next_effect_ordinal==null?[]:[`/workflow-recovery ${startId} ${nodeId} ${value.next_effect_ordinal}`])];
          return inspect('Scheduled Workflow recovery',lines.join('\n'));
        }
        case "/goal":
          return await this.#goal(session, argument);
        case "/status":
          return inspect("Agent Status", renderStatus(state));
        case "/context": {
          const [action = "history", value] = argument.trim().split(/\s+/);
          if (/^input\s+trace:[1-9]\d*$/.test(argument.trim())) return { kind: 'request_input', history: false, traceId: value };
          if (/^input(?:\s+history)?$/.test(argument.trim())) return { kind: 'request_input', history: value === 'history' };
          if (action === "history") {
            const page = await session.projections(value ?? "0");
            return inspect("Historical model projections", page.records.map(head => `${head.activation_id} · ${head.checkpoint_id} · base ${head.base_frontier} · activation Ledger ${head.activation_ledger} · ${head.destination_installation == null ? "local" : "inherited"} from ${head.origin.conversation_id}/${head.origin.activation}\n${head.summary_preview?.text ?? ""}`).join("\n\n") + (page.next_activation ? `\n\n/context history ${page.next_activation}` : ""));
          }
          return usage("/context input [history | trace:<id>] | history [activation]");
        }
        case "/compact":
          return await this.#compact(session, argument);
        case "/debug":
          return inspect("Client diagnostics", renderDebug(state, this.#context.diagnostics()));
        case "/show-reasoning":
          return reasoningPreference(argument);
        case "/expand":
          return expandPreference(argument);
        case "/cancel":
          return await this.#cancel(session, argument);
        case "/agents": {
          const offset=argument ? Number(argument) : 0;
          if(!Number.isSafeInteger(offset)||offset<0)return usage('/agents [page-offset]');
          const previous=offset ? this.#agentPages.get(session) : undefined;
          if(offset&&!previous)return transient('error','Open /agents before following its continuation.');
          const {page,agents}=await session.agentPage(offset,previous);
          if(this.#context.session!==session)return {kind:'none'};
          this.#agentPages.set(session,page);
          return inspect('Agents', agents.map(agent=>`- ${agent.agent_id} · ${agent.agent} · ${agent.state} · activation ${agent.current_activation ?? "none"} · conversation ${agent.child_conversation_id}`).join('\n') + (page.next_offset==null?'\nEnd of Agents.':`\n/agents ${page.next_offset} loads the next bounded page.`) + '\n/agent-read <agent-id> opens its observation.');
        }
        case '/agent-read':
          if(!argument.trim()||/\s/.test(argument.trim()))return usage('/agent-read <agent-id>');
          return {kind:'inspect_agent',agentId:argument.trim()};
        case "/send-message": {
          const split = argument.indexOf(" ");
          if (split < 1 || !argument.slice(split + 1).trim()) return usage("/send-message <agent-id> <message>");
          if (this.#agentMessageSubmissions.has(session)) return transient("error", "An Agent message submission is still awaiting its outcome. Not sent again.");
          this.#agentMessageSubmissions.add(session);
          try {
            await session.sendMessage(argument.slice(0, split), argument.slice(split + 1).trim());
          } finally {
            this.#agentMessageSubmissions.delete(session);
          }
          return transient("info", "Message admitted by the Agent runtime.");
        }
        case "/wait-agent": {
          if (!argument) return usage("/wait-agent <agent-id>");
          const target = await session.waitAgent(argument);
          return transient("info", target.activation_id == null
            ? `${target.agent_id} was inactive at the wait boundary.`
            : target.outcome == null
              ? `${target.agent_id}: admission ${target.activation_id} ended before an activation committed.`
              : `${target.agent_id}: captured activation ${target.activation_id} settled (${target.outcome}).`);
        }
        case "/interrupt-agent": {
          if (!argument) return usage("/interrupt-agent <agent-id>");
          const target = await session.interruptAgent(argument);
          return transient("info", target.activation_id == null
            ? `${target.agent_id} was inactive at the interrupt boundary.`
            : `${target.agent_id}: interruption intent accepted for ${target.activation_id}; settlement remains observable through /wait-agent.`);
        }
        case "/jobs": {
          const supervised = /^supervised(?:\s+(\d+))?$/.exec(argument);
          if (supervised) {
            const offset = Number(supervised[1] ?? 0);
            if (!Number.isSafeInteger(offset)) return usage('/jobs supervised [offset]');
            const read = this.#jobRead = {};
            const { jobs, next_offset } = await session.supervisedJobs(offset);
            if (this.#context.session !== session || this.#jobRead !== read) return { kind: 'none' };
            const lines = jobs.map(job => `${job.id} · ${job.owner_agent_id} · ${job.status} · ${job.label}\n/job-output ${job.id} · /job-kill ${job.id}`);
            if (next_offset != null) lines.push(`/jobs supervised ${next_offset}`);
            return inspect('Supervised Jobs', lines.join('\n\n') || 'No Jobs.');
          }
          if (argument && argument !== 'next' && argument !== 'active') return usage('/jobs [active|next|supervised [offset]]');
          const previous = argument === 'next' ? this.#jobPages.get(session) : undefined;
          if (argument === 'next' && !previous) return transient('info', 'No next page. Start with /jobs or /jobs active.');
          const activeOnly = previous?.activeOnly ?? (argument === 'active');
          const read = this.#jobRead = {};
          const listing = await session.listJobs(activeOnly, previous?.cursor);
          if (this.#context.session !== session || this.#jobRead !== read) return { kind: 'none' };
          if (listing.next_cursor) this.#jobPages.set(session, { activeOnly, cursor: listing.next_cursor });
          else this.#jobPages.delete(session);
          const rows = listing.jobs.map(job => `- ${job.job_id} · ${job.tool_name} · ${job.state}${job.deferred_fields?.length ? "; fields deferred: " + (job.deferred_fields ?? []).map(path => path.join(".")).join(", ") + "; /observation loads bounded original bytes" : ""}`).join("\n") || "No Jobs.";
          const more = listing.next_cursor ? '/jobs next loads older Jobs.' : 'End of Jobs.';
          return inspect('Jobs', `${rows}\nReturned ${listing.returned} of ${listing.matched} Jobs (limit ${listing.limit}). ${more}${activeOnly ? " Active at first page, current states shown." : ""}`);
        }
        case '/job-output': {
          const match = /^(\S+)(?:\s+(wait)(?:\s+(\S+))?)?$/.exec(argument);
          const timeout = match?.[3] === undefined ? undefined : positiveSeconds(match[3]);
          if (!match?.[1] || (match[3] !== undefined && timeout === undefined)) return usage('/job-output <job-id> [wait [timeout-seconds]]');
          const log = await session.jobOutput(match[1], Boolean(match[2]), timeout);
          if (!readCurrent()) return { kind: 'none' };
          return inspect(`Job ${log.job.id}`, [`${log.job.owner_agent_id} · ${log.job.status} · ${log.job.label}`, log.job.detail,
            log.timed_out && 'Observation timed out. The Job continues.', log.truncated && 'Output truncated.', log.full_output_path ?? log.job.full_output_path,
            log.full_output_error, log.output || '(no output)'].filter(Boolean).join('\n'));
        }
        case '/job-kill': {
          const [id, ...reason] = argument.split(/\s+/);
          if (!id) return usage('/job-kill <job-id> [reason]');
          const result = await session.killJob(id, reason.join(' ') || undefined);
          if (!readCurrent()) return { kind: 'none' };
          return inspect(`Job ${id}`, `${result.outcome} · ${result.job.status}\n${result.job.detail ?? ''}`);
        }
        case "/job-status":
        case "/job-wait":
        case "/job-cancel": {
          if (!argument) return usage(`${name} <job-id>`);
          if (name === "/job-cancel") {
            const receipt = await session.cancelJob(argument);
            return inspect("Job", `${receipt.job_id}: cancellation intent accepted; /job-status or /job-wait reads native settlement.`);
          }
          const job = name === "/job-status" ? await session.jobStatus(argument) : await session.waitJob(argument);
          return inspect("Job", `- ${job.job_id} · ${job.tool_name} · ${job.state}${job.deferred_fields?.length ? "; fields deferred: " + (job.deferred_fields ?? []).map(path => path.join(".")).join(", ") + "; /observation loads bounded original bytes" : ""}`);
        }
        case "/quit":
          return { kind: "quit" };
        default:
          return transient("error", `unknown command ${name}. Try /help.`);
      }
    } catch (error) {
      return failure(error);
    }
  }

  /**
   * Selection seams used by the native-data overlays.
   *
   * Every one of them ends in a focus change. None of them replaces a process,
   * detaches another Session, or asks the server to stop anything.
   */
  selectSession(sessionId: string): CommandOutcome {
    return { kind: "focus_session", sessionId, retryInitialization: true };
  }

  selectTreeNode(sessionId: string, nodeId: string): CommandOutcome {
    return { kind: "focus_session", sessionId, nodeId, retryInitialization: true };
  }

  /** Creates an independent Session from an exact historical boundary. */
  async forkAt(
    boundary: SessionUserMessageBoundaryObservation,
  ): Promise<CommandOutcome> {
    const session = this.#context.session;
    if (session === undefined) return transient("info", "choose a Session before submitting commands");
    try {
      const forked = await this.#context.host.forkSession(
        session.sessionId,
        boundary.surface_revision,
        boundary.locator,
        session.nodeId,
      );
      return focusTransition(forked, "forked");
    } catch (error) {
      return failure(error);
    }
  }

  /** Creates a branch node inside the same Session graph. */
  async branchAt(
    boundary: SessionUserMessageBoundaryObservation,
  ): Promise<CommandOutcome> {
    const session = this.#context.session;
    if (session === undefined) return transient("info", "choose a Session before submitting commands");
    try {
      const current = await this.#context.host.readSession(session.sessionId);
      const branched = await this.#context.host.branchSession(
        session.sessionId,
        session.nodeId ?? current.active_node,
        boundary.surface_revision,
        boundary.locator,
      );
      return focusTransition(branched, "branched");
    } catch (error) {
      return failure(error);
    }
  }

  /** Creates a fresh Session from this client's Session settings. */
  async newSession(): Promise<CommandOutcome> {
    try {
      const created = await this.#context.host.createSession(
        this.#context.sessionSettings,
      );
      return focusTransition(created, "created");
    } catch (error) {
      return failure(error);
    }
  }

  async #resume(
    argument: string,
  ): Promise<CommandOutcome> {
    if (argument.length > 0) return this.selectSession(argument);
    const page = await this.#context.host.listSessions();
    return {
      kind: "choose_session",
      sessions: page.sessions,
      nextOffset: page.nextOffset,
      query: "",
    };
  }

  async #sessionInfo(session: AppServerSession): Promise<CommandOutcome> {
    const refreshed = await this.#context.host.readSession(session.sessionId);
    return inspect(
      "Session",
      [
        // An unnamed Session has no name line rather than a placeholder one:
        // the identity below is what it is actually known by.
        ...(refreshed.name == null ? [] : [`name ${refreshed.name}`]),
        `session ${refreshed.id}`,
        `active node ${refreshed.active_node}`,
        `conversation ${refreshed.active_conversation_id}`,
        `nodes ${refreshed.node_count}`,
      ].join("\n"),
    );
  }

  async #compact(
    session: AppServerSession,
    argument: string,
  ): Promise<CommandOutcome> {
    if (new TextEncoder().encode(argument).length > 4096) {
      return transient("error", "compaction instructions must not exceed 4096 UTF-8 bytes");
    }
    const receipt = await session.compactContext(argument || undefined);
    if (!receipt) return transient("info", "No eligible conversation context to compact.");
    return transient('info', 'Compaction complete');
  }

  async #goal(session: AppServerSession, argument: string): Promise<CommandOutcome> {
    const [action = "show", ...words] = argument.trim().split(/\s+/);
    const hasBudget = action === "create" && words[0] === "--budget";
    const budgetText = hasBudget ? words[1] : action === "budget" ? words.join(" ") : undefined;
    let rounds: number | undefined;
    if (hasBudget || action === "budget") {
      if (!budgetText || !/^[1-9]\d{0,9}$/.test(budgetText) || Number(budgetText) > 0xffff_ffff) {
        return transient("error", "Goal budget must be a positive integer through 4294967295.");
      }
      rounds = Number(budgetText);
    }
    const text = (hasBudget ? words.slice(2) : words).join(" ");
    if (action === "create") {
      if (!text) return transient("error", "usage: /goal create [--budget <rounds>] <objective>");
      // The native control owns activation and the returned revision.
      const view = await session.goal({
        action: "create",
        objective: text,
        ...(rounds === undefined ? {} : { budget: rounds }),
      });
      return inspect("Goal", goalSummary(view));
    }
    const view = await session.goal({ action: "show" });
    if (!action || action === "show") return inspect("Goal", goalSummary(view));
    if (!view.current) return transient("error", "No current Goal. Use /goal create <objective>.");
    let mutation: import("../protocol/app-server.ts").GoalMutation;
    if ((action === "pause" || action === "resume" || action === "complete") && !text) mutation = { action };
    else if (action === "blocked" && text) mutation = { action: "block", reason: text };
    else if (action === "edit" && text) mutation = { action: "edit", objective: text };
    else if (action === "budget" && rounds !== undefined) mutation = { action: "budget", rounds };
    else return transient("error", "usage: /goal [show | create [--budget <rounds>] <objective> | pause | resume | complete | blocked <reason> | edit <objective> | budget <rounds>]");
    const updated = await session.goal({ action: "mutate", expected: view.current.reference, mutation });
    return inspect("Goal", goalSummary(updated));
  }

  async #settings(argument: string): Promise<CommandOutcome> {
    const words = argument.match(/"(?:[^"\\]|\\.)*"|\S+/g)?.map(word => word.startsWith('"') ? JSON.parse(word) as string : word) ?? [];
    const usage = transient("error", `usage: /settings [repairs] | [user | workspace ["<canonical absolute path>"]] [repairs | rescan | approval plan|automatic|full_access|inherit | tools help | ${sourcePolicyUsage}]`);
    if (words.length === 1 && words[0] === "repairs") return this.#repairs("current");
    const owner = words.shift() ?? "user";
    const { host, session } = this.#context;
    const client = host.client;
    let target: import("../../../protocol/app-server/v96.ts").SourceTarget;
    if (owner === "user") target = { kind: "user" };
    else if (owner === "workspace" && words[0] === "repairs" && words.length === 1) return this.#repairs("current workspace");
    else if (owner === "workspace" && (words[0] === "source-policy" || words[0] === "tools")) {
      if (!session) return transient("error", 'No Session is focused. Specify a canonical Workspace path for the source policy.');
      const { summary } = await client.call("session/summary", { session_id: session.sessionId }, "session_summary");
      target = { kind: "workspace", directory: summary.cwd };
    } else if (owner === "workspace" && words[0]) target = { kind: "workspace", directory: words.shift()! };
    else return usage;
    if (words[0] === "repairs") return words.length === 1 ? this.#repairs(target) : usage;
    const action = words.shift();
    const readSource = async () => materializeSource((await client.call('configuration/sourcesRead', { target }, 'source_settings')).projection,
      async (reference, offset) => (await client.call('configuration/sourceValueRead', { target, reference, offset, max_bytes: 65_536 }, 'source_value_chunk')).chunk,
      () => true);
    const write = async (expected_revision: string, mutation: import('../../../protocol/app-server/v96.ts').SourceMutation) => {
      const result = await client.call('configuration/sourceWrite', { target, expected_revision, mutation }, 'sources_written');
      return result.revision;
    };
    if (action === 'source-policy') return editSourcePolicy({ words, target, read: readSource, write });
    if (action === 'tools') return this.#toolSettings.run(client, target, words, readSource, write);
    let source = await readSource();
    if (action === "rescan") await client.call("configuration/reconcile", { target }, "configuration_receipt");
    else if (action === "approval") {
      const mode = words.shift();
      if (mode !== "plan" && mode !== "automatic" && mode !== "full_access" && mode !== "inherit") return transient("error", "approval expects plan, automatic, full_access, or inherit");
      await client.call("configuration/sourceWrite", { target, expected_revision: source[target.kind]!.revision,
        mutation: { kind: "config", mutation: { unit: "approval", authored: mode === "inherit" ? null : mode } } }, "sources_written");
    } else if (action) return transient("error", "Unknown Settings action");
    if (action) source = await readSource();
    return inspect(target.kind === "user" ? "User Settings" : "Workspace Settings", JSON.stringify(source, null, 2));
  }

  /**
   * The redacted native repair receipts of the User source, a Workspace
   * source, or both, read authoritatively. Read-only: this never triggers a
   * repair, and nothing in it reaches the conversation.
   *
   * `"current"` is the User and the current Workspace; `"current workspace"`
   * the current Workspace alone. The current Workspace is the one the focused
   * Session is natively bound to — its canonical durable cwd, read from the
   * App Server (`session/summary`, which loads no runtime) — never this
   * client's Session-creation defaults, and never a path resolved on this
   * machine, which may not be the App Server's. The App Server and Session
   * are captured when the command starts: a later focus change does not
   * retarget it, and a result from a replaced App Server is never shown.
   */
  async #repairs(
    target: import("../../../protocol/app-server/v96.ts").SourceTarget | "current" | "current workspace",
  ): Promise<CommandOutcome> {
    const { host, session } = this.#context;
    let workspace: import("../../../protocol/app-server/v96.ts").SourceTarget | undefined;
    if (typeof target === "string") {
      if (session !== undefined) {
        const { summary } = await host.client.call("session/summary", { session_id: session.sessionId }, "session_summary");
        workspace = { kind: "workspace", directory: summary.cwd };
      } else if (target === "current workspace") {
        return transient("error", NO_CURRENT_WORKSPACE);
      }
    } else if (target.kind === "workspace") {
      workspace = target;
    }
    const projection = await host.readSourceRepairs(workspace ?? { kind: "user" });
    if (this.#context.host !== host) return transient("error", "The App Server connection changed during the inspection; nothing was shown. Run it again.");
    const observations: SourceRepairObservation[] = [];
    if (target === "current" || (typeof target !== "string" && target.kind === "user")) {
      observations.push({ target: { kind: "user" }, receipt: projection.user_repair ?? undefined, sequence: projection.repair_sequence });
    }
    if (workspace !== undefined) {
      observations.push({ target: projection.target, receipt: projection.workspace_repair ?? undefined, sequence: projection.repair_sequence });
    }
    const body = renderRepairInspection(observations);
    return inspect("Configuration repairs", target === "current" && workspace === undefined ? `${body}\n\n${NO_CURRENT_WORKSPACE}` : body);
  }

  async #configuration(session: AppServerSession, argument: string): Promise<CommandOutcome> {
    if (argument !== "settings") return transient("error", "usage: /session [settings]");
    // Native commits saved configuration at the Session's own safe boundary;
    // this is inspection only.
    const application = await session.readConfiguration();
    return inspect("Session settings", [
      renderSettings(session.state, await session.configuration()),
      JSON.stringify(application, null, 2),
    ].join("\n"));
  }

  /**
   * `/name` shows the active Session's name, and `/name <text>` sets it.
   *
   * Reporting the current name is the useful answer to a bare `/name`: a
   * Session is unnamed until someone names it, so "this one has no name" is
   * the fact the user is asking about, not a syntax mistake to correct.
   */
  async #name(
    session: AppServerSession,
    argument: string,
  ): Promise<CommandOutcome> {
    const host = this.#context.host;
    if (argument.trim().length === 0) {
      const current = await host.readSession(session.sessionId);
      return transient(
        "info",
        current.name == null
          ? `session ${current.id} is unnamed; use /name <text> to name it`
          : `session name: ${current.name}`,
      );
    }
    const named = await host.renameSession(session.sessionId, argument);
    return transient("info", `session named ${sessionLabel(named)}`);
  }

  async #fork(session: AppServerSession): Promise<CommandOutcome> {
    const page = await session.boundaries();
    return {
      kind: "choose_fork",
      boundaries: page.boundaries,
      nextOffset: page.nextOffset,
    };
  }

  async #tree(session: AppServerSession): Promise<CommandOutcome> {
    // The graph is a durable catalog read and the boundaries are a live Surface
    // read: two owners, two requests, and no third place that could disagree.
    const host = this.#context.host;
    const [current, tree, page] = await Promise.all([
      host.readSession(session.sessionId),
      host.sessionTree(session.sessionId),
      session.boundaries(),
    ]);
    return {
      kind: "choose_tree",
      session: current,
      nodes: tree.nodes,
      nextNodeOffset: tree.nextOffset,
      boundaries: page.boundaries,
      nextHistoryOffset: page.nextOffset,
    };
  }

  /**
   * `/model` — a presentation over the runtime's authoritative model
   * operations.
   *
   * With no argument it opens the searchable selector over the runtime's
   * `model_catalog_get` result. With `show` it renders the projection's own
   * model view. With a model reference it reads the catalog and replaces the
   * whole runtime configuration through `model_set`. It never parses a
   * provider catalog file, never touches a provider SDK, and never resolves
   * an API key.
   */
  async #model(
    session: AppServerSession,
    state: PresentationState,
    argument: string,
  ): Promise<CommandOutcome> {
    // `show` is answered from the projection alone; every other spelling
    // needs the runtime's authoritative catalog.
    if (/^profile(?:\s|$)/.test(argument)) {
      const parts = argument.split(/\s+/);
      const clear = parts.length === 2 && parts[1] === "clear";
      const profile = parts.length === 3 && parts[1] === "set" ? parts[2] : undefined;
      if (!clear && !profile) return transient("error", "usage: /model profile set <id> | /model profile clear");
      const current = await session.modelGet();
      const configured = { ...current.configured };
      if (clear) delete configured.profile;
      else if (profile !== undefined) configured.profile = profile;
      const updated = await session.modelSet(configured);
      return transient("info", withModelOutcomeNotice(session, `Session model profile -> ${updated.configured.profile ?? "model default"}; future independent attempts. Running attempts stay frozen.`));
    }
    if (/^auxiliary(?:\s|$)/.test(argument)) {
      const parts = argument.split(/\s+/);
      const verb = parts[1];
      if (verb === "clear" || verb === "follow") {
        if (parts.length !== 2) return transient("error", AUXILIARY_USAGE);
        const current = await session.modelGet();
        const configured: SessionModelConfig = {
          ...current.configured,
          auxiliary: { mode: "session", profile: { mode: "lowest" } },
        };
        const updated = await session.modelSet(configured);
        return transient(
          "info",
          withModelOutcomeNotice(
            session,
            `Session auxiliary model -> ${describeConfiguredAuxiliaryModel(updated.configured.auxiliary)}; profile strategy ${describeConfiguredAuxiliaryProfile(updated.configured.auxiliary)}; future independent attempts. Running attempts stay frozen.`,
          ),
        );
      }
      if (verb === "set") {
        if (parts.length !== 3) return transient("error", AUXILIARY_USAGE);
        const modelId = parts[2]!;
        // Never treat the first catalog page as the full catalog. Verify the
        // bounded native identity here; native model_set remains the authority
        // for whether that identity is currently selectable.
        if (!isNativeModelId(modelId)) {
          return transient("error", `${modelId} is not a valid native model identity.`);
        }
        const current = await session.modelGet();
        const prev = current.configured.auxiliary;
        const configured: SessionModelConfig = {
          ...current.configured,
          auxiliary: {
            mode: "explicit",
            model: modelId,
            ...(prev?.profile ? { profile: prev.profile } : {}),
            ...(prev?.request_params ? { request_params: prev.request_params } : {}),
            ...(prev?.max_output_tokens != null ? { max_output_tokens: prev.max_output_tokens } : {}),
          },
        };
        const updated = await session.modelSet(configured);
        return transient(
          "info",
          withModelOutcomeNotice(
            session,
            `Session auxiliary model -> ${describeConfiguredAuxiliaryModel(updated.configured.auxiliary)}; profile strategy ${describeConfiguredAuxiliaryProfile(updated.configured.auxiliary)}; overrides preserved; future independent attempts. Running attempts stay frozen.`,
          ),
        );
      }
      if (verb === "profile") {
        const strategy = parts[2];
        const explicitId = parts.length === 4 && strategy === "set" ? parts[3] : undefined;
        const lowest = strategy === "lowest" && parts.length === 3;
        const modelDefault =
          (strategy === "model_default" || strategy === "clear") && parts.length === 3;
        if (!lowest && !modelDefault && explicitId === undefined) {
          return transient("error", AUXILIARY_USAGE);
        }
        const profile = lowest
          ? ({ mode: "lowest" } as const)
          : explicitId !== undefined
            ? ({ mode: "explicit", id: explicitId } as const)
            : ({ mode: "model_default" } as const);
        const current = await session.modelGet();
        const base =
          current.configured.auxiliary ?? ({ mode: "session", profile: { mode: "lowest" } } as const);
        const configured: SessionModelConfig = {
          ...current.configured,
          auxiliary: { ...base, profile },
        };
        const updated = await session.modelSet(configured);
        return transient(
          "info",
          withModelOutcomeNotice(
            session,
            `Session auxiliary profile strategy -> ${describeConfiguredAuxiliaryProfile(updated.configured.auxiliary)}; future independent attempts. Running attempts stay frozen.`,
          ),
        );
      }
      return transient("error", AUXILIARY_USAGE);
    }
    if (argument === "show") {
      return inspect("Model", withModelOutcomeNotice(session, renderModel(state)));
    }
    const page = argument.match(/^page (\d+)$/);
    const catalog = await session.modelCatalog(page ? Number(page[1]) : undefined);
    const models = catalog.models ?? [];
    if (argument.length === 0 || argument === "list" || page) {
      return { kind: "choose_model", models };
    }

    const chosen = models.find((model) => model.model === argument);
    if (chosen === undefined) {
      const known = models.map((model) => model.model).join(", ");
      return transient(
        "error",
        `${argument} is not in the runtime's catalog. Selectable: ${known || "none"}`,
      );
    }
    return this.#selectModel(session, chosen);
  }

  /**
   * Applies one catalog selection as a whole-state replacement.
   *
   * The update affects future admissions only. An already-admitted attempt
   * keeps the model it froze — the runtime enforces that, and the client
   * simply reports both facts truthfully.
   */
  async selectModel(model: CatalogModelView): Promise<CommandOutcome> {
    const session = this.#context.session;
    if (session === undefined) return transient("info", "choose a Session before submitting commands");
    return this.#selectModel(session, model);
  }

  async #selectModel(
    session: AppServerSession,
    model: CatalogModelView,
  ): Promise<CommandOutcome> {
    try {
      const current = (await session.modelGet()).configured;
      const sameModel = current.model === model.model;

      // `/model X` is a deliberate whole-state replacement: the selected
      // primary model gets its own runtime defaults — the runtime resolves
      // its default profile — while the independently configured summary
      // policy is copied from the authoritative current configuration
      // unchanged.
      // Model-name equality cannot prove an explicit durable selection. Send
      // the complete current configuration and let its native owner decide
      // whether to persist inherited intent or return a genuine NoOp.
      const replacement = sameModel ? current : {
        model: model.model,
        requestParams: {},
        auxiliary: current.auxiliary,
      };
      const updated = await session.modelSet(replacement);
      const auxiliaryRecovered =
        current.auxiliary?.mode === "explicit" && updated.configured.auxiliary?.mode !== "explicit";
      const selectionNote = auxiliaryRecovered
        ? `${sameModel ? "profile and overrides preserved" : "primary overrides reset"}; unavailable auxiliary models now follow the primary`
        : sameModel ? "profile, overrides and auxiliary policies preserved" : "primary overrides reset; auxiliary policies preserved";

      const attempt = session.state?.attempt;
      const attemptNote =
        attempt !== undefined && attempt.phase.type === "running"
          ? `current attempt remains ${attempt.model?.primary.model ?? "unavailable"}${attempt.model ? ` (profile ${describeProfile(attempt.model.primary)})` : ""}`
          : "";
      const modelFeedback = attemptNote.length > 0
        ? [
            `session model -> ${updated.configured.model}; ${attemptNote}`,
            `change applies to next attempt (independent admission); ${selectionNote}`,
          ]
        : [
            `session model -> ${updated.configured.model}; ${selectionNote}`,
          ];
      // Leave a visible line for the unanswered-request warning within the
      // transient surface's three-line bound.
      if (!session.modelSelectionOutcomeUnknown) modelFeedback.push(`capabilities: ${updated.effective == null ? "unavailable" : capabilitySummary(updated.effective)}`);
      return transient(
        "info",
        withModelOutcomeNotice(session, modelFeedback.join("\n")),
      );
    } catch (error) {
      return failure(error);
    }
  }

  async #cancel(
    session: AppServerSession,
    argument: string,
  ): Promise<CommandOutcome> {
    if (argument.length > 0) return usage("/cancel (use /job-cancel <job-id> for a Job)");
    const attemptId = await session.cancelCurrentAttempt();
    return transient(
      "info",
      `cancellation requested for attempt ${attemptId}\nThis is acceptance; the runtime owns the terminal settlement.`,
    );
  }
}

function withModelOutcomeNotice(session: AppServerSession, text: string): string {
  return session.modelSelectionOutcomeUnknown
    ? `Earlier model selection outcome unknown; readback cannot settle it.\n${text}`
    : text;
}
