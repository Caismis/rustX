import { InteractionBodies } from './interaction.ts';
import type { AppServerRequestId, AttachmentTarget, HostToolCall, HostToolResponse, InteractionRef, InteractionResponse, RuntimeClientInteractionHeader, ServerRequest } from './v108.ts';

type Call = ServerRequest;
type Provider = Pick<AttachmentTarget, 'conversation_id' | 'runtime_incarnation'>;
export type ProviderRequest = (params: {
  threadId: string;
  runtimeIncarnation: Provider['runtime_incarnation'];
  enabled: boolean;
}) => Promise<unknown>;
export type HostToolHandler = (call: HostToolCall, signal: AbortSignal) => Promise<HostToolResponse>;
const key = (thread: string, ref: InteractionRef) => JSON.stringify([thread, ref.conversation_id, ref.interaction_id]);
const toolKey = (namespace: string | null | undefined, name: string) => JSON.stringify([namespace ?? null, name]);

const object = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === 'object' && !Array.isArray(value);
const validId = (value: unknown): value is AppServerRequestId => typeof value === 'number' ? Number.isSafeInteger(value) : typeof value === 'string' && value.length > 0 && new TextEncoder().encode(JSON.stringify(value)).length <= 256;
const conversation = (value: unknown): value is string => typeof value === 'string' && value.length > 0 && value.length <= 256;

export class ServerCallbacks {
  readonly bodies = new InteractionBodies();
  private pending = new Map<AppServerRequestId, { call: Call; controller: AbortController; sent: boolean }>();
  private interactions = new Map<string, AppServerRequestId>();
  private handlers = new Map<string, HostToolHandler>();
  private providers = new Map<string, Provider>();
  private changes = new Map<string, Promise<void>>();
  private generation = 0;
  private listeners = new Set<(thread?: string) => void>();
  private readonly send: (message: unknown) => Promise<void>;
  constructor(send: (message: unknown) => Promise<void>) { this.send = send; }

  async provide(target: Provider, enabled: boolean, request: ProviderRequest) {
    const { conversation_id: threadId, runtime_incarnation: runtimeIncarnation } = target;
    const generation = this.generation;
    const change = async () => {
      if (generation !== this.generation) throw Error('Host Tool connection retired.');
      if (!enabled && this.providers.get(threadId)?.runtime_incarnation === runtimeIncarnation) {
        this.providers.delete(threadId);
      }
      await request({ threadId, runtimeIncarnation, enabled });
      if (enabled && generation === this.generation) this.providers.set(threadId, { conversation_id: threadId, runtime_incarnation: runtimeIncarnation });
    };
    const previous = this.changes.get(threadId);
    const work = previous ? previous.then(change, change) : change();
    this.changes.set(threadId, work);
    try { await work; }
    finally { if (this.changes.get(threadId) === work) this.changes.delete(threadId); }
  }

  async restoreProviders(request: ProviderRequest, previous = this) {
    if (previous !== this) {
      this.handlers = previous.handlers;
      this.providers = new Map(previous.providers);
    }
    const generation = this.generation;
    for (const target of this.providers.values()) {
      if (generation !== this.generation) return;
      try { await this.provide(target, true, request); }
      catch (error) {
        if (!object(error) || !object(error.error) || !object(error.error.data) || error.error.data.kind !== 'stale_attachment') throw error;
        if (this.providers.get(target.conversation_id) === target) this.providers.delete(target.conversation_id);
      }
    }
  }

  retireAuthority() {
    this.clear();
    this.providers.clear();
    this.handlers.clear();
  }

  installHandler(namespace: string | undefined, name: string, handler: HostToolHandler) {
    const identity = toolKey(namespace, name);
    if (this.handlers.has(identity)) throw Error('Host Tool handler already installed.');
    this.handlers.set(identity, handler);
    return () => { if (this.handlers.get(identity) === handler) this.handlers.delete(identity); };
  }
  onChange(listener: (thread?: string) => void) { this.listeners.add(listener); return () => this.listeners.delete(listener); }
  private changed(thread?: string) { for (const listener of this.listeners) listener(thread); }

  private retire(id: AppServerRequestId) {
    const entry = this.pending.get(id);
    if (!entry) return;
    this.pending.delete(id);
    entry.controller.abort();
    if (entry.call.method === 'item/interaction/request') {
      const header = entry.call.params.interaction;
      this.bodies.retire(header);
      if (this.interactions.get(key(entry.call.params.threadId, header.interaction)) === id) this.interactions.delete(key(entry.call.params.threadId, header.interaction));
    }
  }

  receive(record: unknown): boolean {
    if (!object(record) || !('method' in record)) return false;
    if (record.method === 'serverRequest/resolved') {
      const params = record.params;
      if (record.jsonrpc !== '2.0' || !object(params) || !validId(params.requestId) || !conversation(params.threadId)) throw Error('Invalid server-request resolution.');
      const pending = this.pending.get(params.requestId);
      if (pending && pending.call.params.threadId !== params.threadId) throw Error('Mismatched server-request resolution.');
      this.retire(params.requestId);
      if (pending?.call.method === 'item/interaction/request') this.changed(params.threadId);
      return true;
    }
    if (record.method !== 'item/tool/call' && record.method !== 'item/interaction/request') return false;
    if (record.jsonrpc !== '2.0' || !validId(record.id) || !object(record.params) || !conversation(record.params.threadId)) throw Error('Invalid server request.');
    const params = record.params;
    if (record.method === 'item/tool/call') {
      if (typeof params.turnId !== 'string' || typeof params.callId !== 'string' || typeof params.tool !== 'string' || !(params.namespace == null || typeof params.namespace === 'string') || !('arguments' in params)) throw Error('Invalid Host Tool call.');
    } else {
      if (!object(params.interaction) || !object(params.interaction.interaction) || !conversation(params.interaction.interaction.conversation_id) || typeof params.interaction.interaction.interaction_id !== 'string') throw Error('Invalid interaction callback.');
    }
    const call = record as unknown as Call;
    if (this.pending.has(call.id)) return true;
    if (call.method === 'item/interaction/request') {
      const previous = this.interactions.get(key(call.params.threadId, call.params.interaction.interaction));
      if (previous !== undefined) this.retire(previous);
    }
    if (this.pending.size >= 128) throw Error('Server-request capacity exceeded.');
    const controller = new AbortController();
    this.pending.set(call.id, { call, controller, sent: false });
    if (call.method === 'item/interaction/request') {
      this.interactions.set(key(call.params.threadId, call.params.interaction.interaction), call.id);
      this.changed(call.params.threadId);
    } else {
      const handler = this.handlers.get(toolKey(call.params.namespace, call.params.tool));
      if (handler) {
        const entry = this.pending.get(call.id);
        const handlerCall = structuredClone(call.params);
        void Promise.resolve().then(() => {
          if (this.pending.get(call.id) !== entry || controller.signal.aborted) return;
          return handler(handlerCall, controller.signal);
        }).then(
          result => { if (this.pending.get(call.id) === entry) return this.send({ jsonrpc:'2.0', id:call.id, result: result ?? null }); },
          () => { if (this.pending.get(call.id) === entry) return this.send({ jsonrpc:'2.0', id:call.id, error:{code:-32000,message:'Host Tool handler failed'} }); },
        ).catch(() => {});
      }
    }
    return true;
  }

  headers(thread: string) {
    const headers = [];
    for (const id of this.interactions.values()) {
      const call = this.pending.get(id)?.call;
      if (call?.method === 'item/interaction/request' && call.params.threadId === thread) headers.push(call.params.interaction);
    }
    return headers;
  }
  private delivery(thread: string, interaction: InteractionRef) {
    const id = this.interactions.get(key(thread, interaction));
    return id === undefined ? undefined : this.pending.get(id);
  }
  owns(thread: string, header: RuntimeClientInteractionHeader) {
    const call = this.delivery(thread, header.interaction)?.call;
    return call?.method === 'item/interaction/request' && call.params.interaction === header;
  }
  deliveryId(thread: string, interaction: InteractionRef) { return this.interactions.get(key(thread, interaction)); }
  canAnswer(thread: string, interaction: InteractionRef) { return this.delivery(thread, interaction)?.sent === false; }
  async answer(thread: string, interaction: InteractionRef, response?: InteractionResponse) {
    const entry = this.delivery(thread, interaction);
    if (!entry || entry.sent) throw Error('Server request is no longer accepting responses.');
    const id = entry.call.id;
    entry.sent = true;
    await this.send(response === undefined
      ? { jsonrpc:'2.0', id, error:{code:-32000,message:'Interaction declined'} }
      : { jsonrpc:'2.0', id, result:response });
  }
  clear() {
    this.generation++;
    this.changes.clear();
    for (const id of this.pending.keys()) this.retire(id);
    this.changed();
  }
}
