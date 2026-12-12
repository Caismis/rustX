import { parseObservedValue } from '../../../../protocol/app-server/domain-observation';
import { readTraceCollection, readTraceValue } from '../../client/trace-content';
import type { TraceFieldReader } from '../../client/trace';
import { readEditor } from '../../../../protocol/app-server/editor';
import type { CompletedResponseView, AttachmentTarget, SessionUserMessageBoundaryObservation, CanonicalContentLocator, UserInputBlock } from '../../../../protocol/app-server/v90';
import { AppServerClient } from '../../client/app-server';
import { sameTarget } from '../../../../protocol/app-server/attachment-identity';
import { selectSessionModel } from '../model-preference';
import { lineageSwitchSafe } from '../../bindings/projection';
import { finishForkSession } from './fork-session';
import { localeController } from '../../locale/controller';
import { displayText, message, translator } from '../../locale/translation';

export interface HistoricalSelection {
  target: AttachmentTarget;
  nodeId: string;
  boundary: Pick<SessionUserMessageBoundaryObservation, 'locator' | 'surface_revision'> | CompletedResponseView;
}
export type HistoryAction = 'fork' | 'branch' | 'retry';
/** The lineage actions a completed response offers in place. */
export type ResponseAction = Extract<HistoryAction, 'fork' | 'retry'>;

/** Preserve the destination-owned receipts and the original block layout for unchanged retries. */
function replaceEditorText(content: UserInputBlock[], text: string): UserInputBlock[] {
  const edited: UserInputBlock[] = [];
  let sawText = false;
  for (const block of content) {
    if (block.type === 'upload') edited.push(block);
    else if (!sawText) {
      if (text.trim()) edited.push({ type: 'text', text });
      sawText = true;
    }
  }
  if (!sawText && text.trim()) edited.unshift({ type: 'text', text });
  return edited;
}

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
    const [current, catalog] = await Promise.all([
      this.client.reads.modelRead(this.target,this.current),
      this.client.reads.modelCatalogRead(this.target,this.current),
    ]);
    this.requireCurrent();
    if (this.client.getSnapshot().views[this.sessionId]?.modelMutation) await this.client.repairAgentModel(this.sessionId);
    this.requireCurrent(); return { current, catalog: catalog.catalog, page:catalog.page };
  }
  async setModel(model: string, profile?: string) {
    this.requireCurrent();
    // Pick an exact catalog identity. Changing model resets model-specific overrides
    // to its native defaults; no provider inference or configuration editor.
    await selectSessionModel(this.client, this.sessionId, { model, ...(profile === undefined ? {} : { profile }) });
    if (!this.current()) return;
    await this.client.repairAgentModel(this.sessionId);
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
  async userSelection(locator: CanonicalContentLocator): Promise<HistoricalSelection> {
    this.requireCurrent();
    const nodeId = this.admission!.nodeId;
    const { boundary } = await this.client.request({ method: 'session/messageBoundary', params: {
      session_id: this.sessionId, node_id: nodeId, boundary: locator,
    } }, 'session_message_boundary', undefined, this.current);
    this.requireCurrent();
    if (!boundary || boundary.node_id !== nodeId || boundary.conversation_id !== this.target.conversation_id) {
      throw new Error('This message has no replayable native input.');
    }
    return { target: this.target, nodeId, boundary: { locator: boundary.boundary, surface_revision: boundary.surface_revision } };
  }
  async transition(action: HistoryAction, selection: HistoricalSelection, replacementText?: string) {
    this.requireCurrent();
    if (!sameTarget(selection.target, this.target)) throw new Error('Historical selection belongs to another attachment.');
    if (action !== 'fork' && !lineageSwitchSafe(this.client.getSnapshot().views[this.sessionId])) throw new Error('Wait for unresolved requests, accepted inbound and the current attempt to settle before switching lineage.');
    const response = 'closing_locator' in selection.boundary ? selection.boundary : undefined;
    const boundary: CanonicalContentLocator | undefined | null = response ? (action === 'retry' ? response.retry_locator : response.closing_locator) : ('locator' in selection.boundary ? selection.boundary.locator : undefined);
    if (!boundary) throw new Error('No native replay input for this response.');
    const params = { side: response && action !== 'retry' ? 'after' as const : 'before' as const, session_id: this.sessionId, node_id: selection.nodeId, surface_revision: selection.boundary.surface_revision, boundary };
    // Fork copies native settings: authorize the source before creating a child,
    // even when its existing attachment needs no new admission.
    const admitted = action === 'fork' ? await this.client.admitSessionOperation(this.sessionId, this.current) : this.current;
    if (!admitted || !(typeof admitted === 'function' ? admitted() : admitted.current())) return;
    this.requireCurrent();
    const state = this.client.getSnapshot();
    const source = state.views[this.sessionId]?.summary ?? state.sessions.find(session => session.id === this.sessionId);
    const sourceTitle = source?.name ?? source?.generated_title?.text ?? source?.preview;
    // Never substitute a newer revision, retry on refusal, or copy browser history.
    const result = await this.client.request(action === 'fork' ? { method: 'thread/fork', params } : { method: 'session/branch', params }, 'session_transition', undefined, admitted);
    // Native acknowledgement remains observable after presentation supersession.
    const warning = action === 'fork' ? await finishForkSession(this.client, result, sourceTitle, this.generation) : undefined;
    if (action !== 'fork' && this.client.getSnapshot().generation === this.generation) void this.client.listSessions().catch(() => {});
    if (!this.current()) return;
    if (warning) throw new Error(warning);
    if (result.durability_diagnostic) throw new Error(`Lineage committed with durability uncertainty: ${result.durability_diagnostic}. Inspect Sessions/tree; do not repeat the mutation.`);
    const session = result.session;
    const continuing = () => this.navigationCurrent() && this.client.getSnapshot().generation === this.generation;
    // Retry can read the successor's durable locator while the source is still selected.
    const readCurrent = action === 'retry' ? this.current : continuing;
    const locator = result.editor;
    const restore = async () => {
      const editor = locator ? await readEditor(locator,
        async (block_index, offset) => (await this.client.request({ method: 'session/editorRead', params: { locator, block_index, offset, max_bytes: 65_536 } }, 'editor_page', undefined, readCurrent)).page,
        readCurrent) : undefined;
      const content = editor?.content ?? [];
      const notice = editor?.unavailableAttachments ? message('commands:editor.unavailable-attachments', { count: editor.unavailableAttachments }) : undefined;
      const input = action === 'retry' && replacementText !== undefined ? replaceEditorText(content, replacementText) : content;
      if (action === 'retry' && (!editor || !input.length)) {
        throw new Error(notice ? displayText(translator(localeController.getSnapshot().active), notice) : 'No replay input is available.');
      }
      return { content, input, notice };
    };
    const restored = restore();
    const attach = async () => {
      if (action === 'retry') {
        try { await restored; } catch (error) {
          const detail = error instanceof Error ? error.message : String(error);
          throw new Error(`Branch ${session.active_node} committed. ${detail} Open it from the Session tree.`, { cause: error });
        }
      }
      if (!this.current()) return;
      if (action !== 'fork') {
        if (!lineageSwitchSafe(this.client.getSnapshot().views[this.sessionId])) throw new Error(`Branch ${session.active_node} committed, but the source now has unresolved inbound or accepted work. Open it from Session tree after execution settles; do not repeat the branch.`);
        await this.client.switchNode(this.sessionId, session.active_node, continuing);
      }
      if (!continuing()) return;
      if (action === 'retry') {
        const sameNode = () => continuing() && this.client.getSnapshot().views[session.id]?.nodeId === session.active_node;
        await this.client.recordSubmissionIntent(session.id, session.active_node, sameNode);
      }
      if (continuing()) await this.attachForCommand(session.id, session.active_node, continuing);
      return true;
    };
    const [attachment, editor] = await Promise.allSettled([attach(), restored]);
    if (attachment.status === 'rejected') throw attachment.reason;
    if (editor.status === 'rejected') throw editor.reason;
    if (!attachment.value || !continuing()) return;
    const { content: editorContent, input, notice } = editor.value;
    const target = this.client.target(session.id);
    if (target.conversation_id !== session.active_conversation_id) throw new Error('Transition attached a different Conversation; execution refused.');
    let replay: { target: AttachmentTarget; messageId: string } | undefined;
    if (action === 'retry') {
      const accepted = await this.client.sendContent(session.id, input, 'send', undefined, continuing);
      replay = { target, messageId: accepted.message_id };
      if (!continuing() || !sameTarget(this.client.getSnapshot().views[session.id]?.target, target)) return;
    }
    if (!continuing() || !sameTarget(this.client.getSnapshot().views[session.id]?.target, target)) return;
    return { session, content: action === 'retry' ? [] : editorContent, replay, notice };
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
      if (!/^capabilities\.(configured_tools|tools|available_tools|skills|sources)$/.test(field.domain)) throw Error('Tool directory field changed.');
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
  private attachForCommand(sessionId: string, node: string, current: () => boolean) {
    // Supplementary model/catalog reads may finish after the claim is usable.
    return new Promise<void>((resolve, reject) => {
      void this.client.attach(sessionId, node, current, () => resolve()).then(resolve, reject);
    });
  }
  async openNode(nodeId: string, conversationId: string) {
    this.requireCurrent();
    if (conversationId !== this.target.conversation_id) {
      if (!lineageSwitchSafe(this.client.getSnapshot().views[this.sessionId])) throw new Error('Wait for unresolved requests, accepted inbound and the current attempt to settle before switching lineage.');
      await this.client.switchNode(this.sessionId, nodeId, () => this.navigationCurrent() && this.client.getSnapshot().generation === this.generation);
      if (!this.navigationCurrent() || this.client.getSnapshot().generation !== this.generation) return;
      await this.attachForCommand(this.sessionId, nodeId, () => this.navigationCurrent() && this.client.getSnapshot().generation === this.generation);
    }
    if (!this.navigationCurrent() || this.client.getSnapshot().generation !== this.generation) return;
    if (this.client.target(this.sessionId).conversation_id !== conversationId) throw new Error('Different Conversation attached; inspect native state.');
    return true;
  }
}
