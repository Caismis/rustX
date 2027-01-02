import { parseObservedValue } from '../../../../protocol/app-server/domain-observation';
import { readTraceCollection, readTraceValue } from '../../client/trace-content';
import type { TraceFieldReader } from '../../client/trace';
import { readEditor } from '../../../../protocol/app-server/editor';
import type { CompletedResponseView, AttachmentTarget, SessionUserMessageBoundaryObservation, CanonicalContentLocator, UserInputBlock } from '../../../../protocol/app-server/v109';
import { AppServerClient } from '../../client/app-server';
import { sameTarget } from '../../../../protocol/app-server/attachment-identity';
import { selectSessionModel } from '../model-preference';
import { canActivateHistory, lineageSwitchSafe } from '../../bindings/projection';
import { forkWarning } from './fork-session';

export interface HistoricalSelection {
  target: AttachmentTarget;
  nodeId: string;
  boundary: Pick<SessionUserMessageBoundaryObservation, 'locator' | 'surface_revision'> | CompletedResponseView;
}
export type HistoryAction = 'fork' | 'branch' | 'retry';
/** The lineage actions a completed response offers in place. */
export type ResponseAction = Extract<HistoryAction, 'fork' | 'retry'>;

export class CommandSession {
  readonly target: AttachmentTarget;
  private readonly generation: number;
  private readonly admission: ReturnType<AppServerClient['getSnapshot']>['views'][string]['attachmentObservation'];
  constructor(readonly client: AppServerClient, readonly sessionId: string, private readonly navigationCurrent: () => boolean) {
    this.target = client.target(sessionId);
    this.admission = client.getSnapshot().views[sessionId].attachmentObservation;
    this.generation = client.getSnapshot().generation;
  }
  current = () => {
    const state = this.client.getSnapshot(), view = state.views[this.sessionId];
    return this.navigationCurrent() && state.connection === 'connected' && state.generation === this.generation
      && this.client.isAttachmentControlCurrent(this.sessionId, view?.attachmentObservation) && sameTarget(view?.target, this.target);
  };
  private requireCurrent() { if (!this.current()) throw new Error('Obsolete command view. Inspect current authoritative state.'); }
  async models() {
    this.requireCurrent();
    const mutation = this.client.getSnapshot().views[this.sessionId]?.modelMutation;
    const current = mutation
      ? (await this.client.repairAgentModel(this.sessionId))?.model
      : await this.client.reads.modelRead(this.target, this.current);
    this.requireCurrent();
    if (!current) throw new Error('Reread native model state before continuing.');
    const catalog = await this.client.reads.modelCatalogRead(this.target, this.current);
    this.requireCurrent(); return { current, catalog: catalog.catalog, page:catalog.page };
  }
  async setModel(model: string, profile?: string) {
    this.requireCurrent();
    await selectSessionModel(this.client, this.sessionId, { model, ...(profile === undefined ? {} : { profile }) });
    if (this.current()) return this.models();
  }
  async boundaries(offset = 0) {
    this.requireCurrent();
    const page = await this.client.request({ method: 'session/boundaries', params: { target: this.target, offset, limit: 32 } }, 'boundaries');
    this.requireCurrent();
    const nodeId = this.admission!.nodeId;
    return { selections: page.boundaries.map(boundary => ({ target: this.target, nodeId: nodeId!, boundary })), nextOffset: page.next_offset };
  }
  async responseSelection(response: CompletedResponseView): Promise<HistoricalSelection> {
    this.requireCurrent();
    return { target: this.target, nodeId: this.admission!.nodeId, boundary: response };
  }
  async transition(action: HistoryAction, selection: HistoricalSelection) {
    this.requireCurrent();
    if (!sameTarget(selection.target, this.target)) throw new Error('Historical selection belongs to another attachment.');
    if (action === 'branch' && !lineageSwitchSafe(this.client.getSnapshot().views[this.sessionId])) throw new Error('Wait for unresolved requests, accepted inbound and the current attempt to settle before switching lineage.');
    const response = 'closing_locator' in selection.boundary ? selection.boundary : undefined;
    const boundary: CanonicalContentLocator | undefined | null = response ? (action === 'retry' ? response.retry_locator : response.closing_locator) : ('locator' in selection.boundary ? selection.boundary.locator : undefined);
    if (!boundary) throw new Error('No native replay input for this response.');
    const continuing = () => this.navigationCurrent() && this.client.getSnapshot().generation === this.generation;
    if (action === 'retry') {
      if (selection.nodeId !== this.admission!.nodeId) throw new Error('Historical selection belongs to another node.');
      return submitRetry(this.client, this.sessionId, this.navigationCurrent, boundary, undefined, selection.boundary.surface_revision);
    }
    const params = { side: response ? 'after' as const : 'before' as const, session_id: this.sessionId, node_id: selection.nodeId, surface_revision: selection.boundary.surface_revision, boundary };
    const admitted = action === 'fork' ? await this.client.admitSessionOperation(this.sessionId, this.current) : this.current;
    if (!admitted || !(typeof admitted === 'function' ? admitted() : admitted.current())) return;
    this.requireCurrent();
    const result = action === 'fork' ? await this.client.forkSession(params, admitted)
      : await this.client.request({ method: 'session/branch', params }, 'session_transition', undefined, admitted);
    const warning = action === 'fork' ? forkWarning(result) : undefined;
    if (this.client.getSnapshot().generation === this.generation) void this.client.listSessions().catch(() => {});
    if (!this.current()) return;
    if (warning) throw new Error(warning);
    if (result.durability_diagnostic) throw new Error(`Lineage committed with durability uncertainty: ${result.durability_diagnostic}. Inspect Sessions/tree; do not repeat the mutation.`);
    const session = result.session;
    const locator = result.editor;
    const restored = locator ? readEditor(locator,
      async (block_index, offset) => (await this.client.request({ method: 'session/editorRead', params: { locator, block_index, offset, max_bytes: 65_536 } }, 'editor_page', undefined, continuing)).page,
      continuing) : undefined;
    const attach = async () => {
      if (!this.current()) return;
      if (action !== 'fork') {
        if (!lineageSwitchSafe(this.client.getSnapshot().views[this.sessionId])) throw new Error(`Branch ${session.active_node} committed, but the source now has unresolved inbound or accepted work. Open it from Session tree after execution settles; do not repeat the branch.`);
        await this.client.switchNode(this.sessionId, session.active_node, continuing);
      }
      if (!continuing()) return;
      await attachForCommand(this.client, session.id, session.active_node, continuing);
      return true;
    };
    const [attachment, editor] = await Promise.allSettled([attach(), restored]);
    if (attachment.status === 'rejected') throw attachment.reason;
    if (editor.status === 'rejected') throw editor.reason;
    if (!attachment.value || !continuing()) return;
    const target = this.client.target(session.id);
    if (target.conversation_id !== session.active_conversation_id) throw new Error('Transition attached a different Conversation.');
    return { session, content: editor.value?.content ?? [], replay: undefined };
  }
  async tools() {
    this.requireCurrent();
    const result = await this.client.request({ method: 'resources/read', params: { target: this.target } }, 'domain_page');
    this.requireCurrent();
    const page = result.page, cut = page.read_cut, item = page.items[0];
    if (!item || page.items.length !== 1 || page.domain !== 'capabilities') throw Error('Tool directory header is unavailable.');
    const fields = page.collections ?? [];
    if (!item.deferred && item.value != null && item.body_complete !== false && fields.every(field => field.next_offset == null)) return page;
    const reader: TraceFieldReader = {
      page: async (cut, domain, offset, current) => (await this.client.request({ method: 'conversation/checkpointPage', params: { target: this.target, cut, domain, offset, limit: 32 } }, 'checkpoint_page', undefined, current)).page,
      value: async (cut, field, offset, current) => (await this.client.request({ method: 'conversation/checkpointValueRead', params: { target: this.target, cut, ...field, offset, max_bytes: 65536 } }, 'checkpoint_value_chunk', undefined, current)).chunk,
      content: async (_cut, ref, offset, current) => this.client.reads.readContent(this.target, undefined, ref, offset, current),
    };
    const value: Record<string, unknown> = { ...(item.value as Record<string, unknown> | null) };
    if (item.value == null || item.deferred) {
      if (!fields.length) throw Error('Tool directory source is unavailable.');
      value.revision = parseObservedValue((await readTraceValue(reader, cut, { domain: page.domain, item_offset: 0, path: ['revision'] }, this.current)).text);
    }
    for (const field of fields) {
      if (!/^capabilities\.(tools|available_tools|skills|sources)$/.test(field.domain)) throw Error('Tool directory field changed.');
      if (item.value != null && !item.deferred && field.next_offset == null) continue;
      const rows = await readTraceCollection(reader, cut, field, this.current);
      const values: unknown[] = [];
      for (const row of rows) values.push(row.deferred || row.value == null || row.body_complete === false
        ? parseObservedValue((await readTraceValue(reader, cut, { domain: field.domain, item_offset: Number(row.offset), path: [] }, this.current)).text) : row.value);
      value[field.domain.slice('capabilities.'.length)] = values;
    }
    this.requireCurrent();
    return { ...page, items: [{ ...item, value, deferred: false, body_complete: true }] };
  }
  async tree(offset = 0) {
    this.requireCurrent();
    const result = await this.client.request({ method: 'session/tree', params: { session_id: this.sessionId, offset, limit: 32 } }, 'tree');
    this.requireCurrent();
    const attached = result.nodes.find(node => node.conversation_id === this.target.conversation_id);
    if (attached) this.client.assertAttachmentNode(this.target, attached.id);
    return result;
  }
  async openNode(nodeId: string, conversationId: string) {
    this.requireCurrent();
    if (conversationId !== this.target.conversation_id) {
      if (!lineageSwitchSafe(this.client.getSnapshot().views[this.sessionId])) throw new Error('Wait for unresolved requests, accepted inbound and the current attempt to settle before switching lineage.');
      await this.client.switchNode(this.sessionId, nodeId, () => this.navigationCurrent() && this.client.getSnapshot().generation === this.generation);
      if (!this.navigationCurrent() || this.client.getSnapshot().generation !== this.generation) return;
      await attachForCommand(this.client, this.sessionId, nodeId, () => this.navigationCurrent() && this.client.getSnapshot().generation === this.generation);
    }
    if (!this.navigationCurrent() || this.client.getSnapshot().generation !== this.generation) return;
    if (this.client.target(this.sessionId).conversation_id !== conversationId) throw new Error('Different Conversation attached; inspect native state.');
    return true;
  }
}

export async function submitRetry(client: AppServerClient, sessionId: string, navigationCurrent: () => boolean, boundary: CanonicalContentLocator, replacement?: string, surface_revision?: string) {
  const state = client.getSnapshot(), generation = state.generation;
  const view = state.views[sessionId], node_id = view?.nodeId, conversation_id = view?.nodeConversationId;
  const ownership_generation = view?.passiveHistory ? view.historyOwnership : view?.summary?.ownership_generation;
  if (!node_id || !conversation_id || !ownership_generation || !navigationCurrent()) throw new Error('Obsolete branch source. Refresh before continuing.');
  if (!lineageSwitchSafe(view) && !canActivateHistory(view)) throw new Error('Wait for unresolved requests, accepted inbound and the current attempt to settle before switching lineage.');
  const continuing = () => navigationCurrent() && client.getSnapshot().generation === generation;
  const { session, message_id } = await client.submitBranch({
    target: { session_id: sessionId, node_id, conversation_id }, ownership_generation, surface_revision, boundary, replacement,
  }, continuing);
  if (!continuing()) return;
  void client.listSessions().catch(() => {});
  await attachForCommand(client, session.id, session.active_node, continuing);
  if (!continuing()) return;
  const target = client.target(session.id);
  if (target.conversation_id !== session.active_conversation_id) throw new Error('The accepted branch is no longer attached.');
  return { session, content: [] as UserInputBlock[], replay: { target, messageId: message_id } };
}

function attachForCommand(client: AppServerClient, sessionId: string, node: string, current: () => boolean) {
  return new Promise<void>((resolve, reject) => {
    void client.attach(sessionId, node, current, () => resolve()).then(resolve, reject);
  });
}
