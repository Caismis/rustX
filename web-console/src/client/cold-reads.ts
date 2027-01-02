import type { MessageSearchHit, ConversationWindowAt } from '../../../protocol/app-server/v110';
import { HISTORY_PAGE_SIZE, historySources, installTranscriptWindow, readTranscriptPages, sameReadCut, transcriptHydrated, prependTranscript, replaceTranscript, type TranscriptCache } from './transcript';
import type { ClientView, ConnectionRequest, OperationAdmission, SessionView } from './contracts';
import type { SessionReads } from './session-reads';

/** What cold durable reads read from and write to their client. */
export interface ColdReadPort {
  request: ConnectionRequest;
  state(): Readonly<ClientView>;
  current(generation: number): boolean;
  epoch(id: string): number | undefined;
  admit(id: string, current: () => boolean): Promise<false | OperationAdmission>;
  readSettings: SessionReads['readSettings'];
  setSession(id: string, patch: Partial<Pick<SessionView, 'preview' | 'tracePreview' | 'statisticsPreview' | 'settings'>>): void;
}

/** Shared durable cold-read condition: a wanted, non-deleting Session with no
 * live attachment claim that is either opening (`attaching`) or holding
 * read-only `passiveHistory`. */
export function isDurableColdRead(view?: SessionView): boolean {
  return !!view && view.attachmentIntent === 'wanted' && !view.deleting && !view.target
    && (view.attachment === 'attaching' || !!view.passiveHistory && view.attachment === 'detached');
}

/** Read-only durable history of a Session that is opening or passive. One observation scope is fixed to the
 * exact native Node and Conversation, so a late read can never replace a live
 * view or an execution snapshot. DSH history is readable without activation. */
export class ColdReads {
  constructor(private readonly port: ColdReadPort) {}
  /** Search previews never claim an attachment or publish into a Session view. */
  async searchDestination(hit: MessageSearchHit, current: () => boolean, preview?: () => void) {
    const { session_id, node_id, conversation_id, anchor_message_id } = hit;
    const summary = async () => (await this.port.request({ method: 'session/summary', params: { session_id } }, 'session_summary', undefined, current)).summary;
    const initial = await summary();
    if (!current() || initial.id !== session_id) return;
    const { node } = await this.port.request({ method: 'session/node', params: { session_id, node_id } }, 'node', undefined, current);
    if (!current() || node.id !== node_id || node.conversation_id !== conversation_id) return;
    const stillActive = async () => {
      const latest = await summary();
      return current() && latest.id === session_id && latest.active_node === initial.active_node
        && latest.ownership_generation === initial.ownership_generation;
    };
    if (initial.active_node === node_id) return await stillActive() ? { type: 'live' as const } : undefined;
    preview?.();
    const result = await this.port.request({ method: 'session/history', params: {
      session_id, node_id, at: { type: 'message', id: anchor_message_id, cut: null }, limit: HISTORY_PAGE_SIZE,
    } }, 'session_history', undefined, current);
    const { page, cut, target_cursor } = result.window;
    const entry = page.entries?.find(row => row.cursor === target_cursor);
    if (!current() || result.conversation_id !== conversation_id || cut.conversation_id !== conversation_id
      || entry?.item.type !== 'message' || entry.item.message.id !== anchor_message_id
      || (hit.tool_occurrence == null ? entry.item.message.id !== hit.message_id || entry.item.message.role !== hit.role
        : !entry.tool_calls?.some(call => call.block_index === hit.tool_occurrence))) return;
    if (await stillActive())
      return { type: 'preview' as const, page };
  }

  /** One observation scope for all cold durable reads. The Conversation is
   * exact native Node evidence, never inferred from whichever response arrives first. */
  scope(id: string, admitted: () => boolean = () => true, opening?: Promise<unknown>) {
    const view = this.port.state().views[id];
    if (!view?.nodeId || !view.nodeConversationId) return;
    const node = view.nodeId, conversation = view.nodeConversationId;
    const generation = this.port.state().generation, epoch = this.port.epoch(id), revision = view.attachmentIntentRevision ?? 0;
    const current = () => {
      const latest = this.port.state().views[id];
      return admitted() && this.port.current(generation) && this.port.epoch(id) === epoch
        // Resume can acknowledge before the first checkpoint. Only the opening
        // preview may bridge that gap, never a separate trace or paging reader.
        && (isDurableColdRead(latest) || !!opening && latest?.attachmentIntent === 'wanted'
          && latest.attachment === 'attached' && latest.target?.conversation_id === conversation
          && latest.observationState === 'checkpointLoading' && !latest.snapshot)
        && (latest.attachmentIntentRevision ?? 0) === revision
        && latest.nodeId === node && latest.nodeConversationId === conversation;
    };
    return { node, conversation, current };
  }
  async previewOpening(id: string, opening: Promise<unknown> | undefined, unloaded: boolean) {
    if (!unloaded && opening) {
      const scope = this.scope(id, undefined, opening);
      if (!scope) return;
      // Status can disappear during resync while the Host remains resident.
      // Give its checkpoint the same head start during that gap.
      let timer: ReturnType<typeof setTimeout> | undefined;
      const slow = new Promise<void>(resolve => { timer = setTimeout(resolve, 100); });
      await Promise.race([opening.catch(() => {}), slow]);
      clearTimeout(timer);
      if (!scope.current()) return;
    }
    if (!this.port.state().views[id]?.readingBookmark?.message) void this.readHistoryPreview(id, opening);
    if (isDurableColdRead(this.port.state().views[id])) void this.readMetadata(id, () => true);
  }
  async readHistoryPreview(id: string, opening?: Promise<unknown>, previousJournal?: string) {
    const original = this.port.state().views[id]?.preview;
    let epoch = original?.history.epoch;
    const scope = this.scope(id, () => this.port.state().views[id]?.preview?.history.epoch === epoch, opening);
    if (!scope?.current()) return;
    const { node, conversation, current } = scope;
    let admission: OperationAdmission | undefined;
    const allowed = () => current() && (!admission || admission.current());
    const retained = this.port.state().views[id]?.tracePreview?.cache;
    const through = retained?.page.read_cut?.through ?? previousJournal;
    let statuses = original?.statuses;
    const publish = (history: TranscriptCache) => {
      if (!allowed()) return;
      const view = this.port.state().views[id];
      const cut = history.page.source_cut?.read;
      const stale = !view?.preview?.history.page.source_cut && retained && view?.tracePreview?.cache.epoch === retained.epoch
        && cut && (through == null || BigInt(through) < BigInt(cut.journal));
      epoch = history.epoch;
      this.port.setSession(id, { preview: { conversationId: conversation, history, statuses }, ...(stale ? { tracePreview: undefined } : {}) });
    };
    try {
      if (this.port.state().views[id]?.passiveHistory) {
        admission = await this.port.admit(id, current) || undefined;
        if (!admission || !allowed()) return;
      }
      const preview = this.port.state().views[id]?.preview;
      let cache = preview?.conversationId === conversation && !preview.history.initialLoading ? preview.history : undefined;
      let cut = cache?.page.source_cut?.read;
      if (!cache) {
        const bookmark = this.port.state().views[id]?.readingBookmark;
        const at: ConversationWindowAt = bookmark?.conversationId === conversation && bookmark.message
          ? { type: 'message', id: bookmark.message, cut: null } : { type: 'latest' };
        const totals = this.port.state().views[id]?.passiveHistory === 'observing';
        const result = await this.port.request({ method: 'session/history', params: {
          session_id: id, node_id: node, at, limit: HISTORY_PAGE_SIZE, ...(totals && { statistics: true }),
        } }, 'session_history', undefined, admission ?? current);
        if (!allowed()) return;
        if (result.conversation_id !== conversation || result.window.cut.conversation_id !== conversation) throw new Error('Invalid history page.');
        statuses = result.window.statuses;
        const { source_cut, statistics } = result.window.page;
        if (totals && source_cut?.inherited_through === '0') {
          if (statistics && sameReadCut(source_cut.read, result.window.cut)) this.port.setSession(id, {
            statisticsPreview: { conversationId: conversation, nodeId: node, cut: historySources(source_cut), statistics, occupancy: result.window.occupancy },
          });
          void this.readSettings(id, allowed).catch(() => {});
        }
        if (at.type === 'message') {
          publish(installTranscriptWindow(result.window, preview?.history));
          return;
        }
        cut = result.window.cut;
        cache = { ...replaceTranscript(result.window.page, preview?.history), loading: true, initialLoading: true };
        if (!preview) publish(cache);
      } else {
        if (cache.window || cache.loading || cache.error || cache.page.next_cursor == null || transcriptHydrated(cache)) return;
        cache = { ...cache, loading: true, initialLoading: true, error: undefined };
        publish(cache);
      }
      for (let remaining = 15; remaining && allowed() && cache.page.next_cursor != null && !transcriptHydrated(cache); remaining--) {
        const before: string = cache.page.next_cursor;
        const result = await this.port.request({ method: 'session/history', params: { session_id: id, node_id: node, at: { type: 'older', before, cut }, limit: HISTORY_PAGE_SIZE } }, 'session_history', undefined, admission ?? current);
        if (!allowed()) return;
        if (result.conversation_id !== conversation || result.window.cut.conversation_id !== conversation || cut && !sameReadCut(cut, result.window.cut) || result.window.page.next_cursor != null && BigInt(result.window.page.next_cursor) >= BigInt(before)) throw new Error('Invalid history page.');
        const extended = prependTranscript(cache, result.window.page);
        if (extended === cache) break;
        cache = { ...extended, loading: true, initialLoading: true };
      }
      publish({ ...cache, loading: false, initialLoading: false });
    } catch (error) {
      if (!allowed()) return;
      const latest = this.port.state().views[id]?.preview;
      if (latest?.conversationId === conversation) {
        publish({ ...latest.history, loading: false, initialLoading: false, error: String(error) });
      } else {
        await opening?.catch(() => {});
        if (allowed() && this.port.state().views[id]?.passiveHistory) {
          publish({ page: { entries: [], next_cursor: null }, epoch: 1, loading: false, error: String(error) });
        }
      }
    } finally {
      const latest = this.port.state().views[id]?.preview;
      if (current() && latest?.conversationId === conversation && latest.history.initialLoading) {
        this.port.setSession(id, { preview: { ...latest, history: { ...latest.history, loading: false, initialLoading: false } } });
      }
    }
  }
  private async readSettings(id: string, current: () => boolean) {
    const result = await this.port.readSettings(id, current);
    if (current()) this.port.setSession(id, { settings: result.settings });
  }
  async readMetadata(id: string, admitted: () => boolean) {
    const scope = this.scope(id, admitted); if (!scope) return;
    const { node, conversation, current } = scope;
    await Promise.allSettled([
      this.port.request({ method: 'session/statistics', params: { session_id: id, node_id: node } }, 'session_statistics', undefined, current)
        .then(result => { if (current() && result.conversation_id === conversation && result.read_cut.conversation_id === conversation) this.port.setSession(id, { statisticsPreview: { conversationId: result.conversation_id, nodeId: node, cut: result.read_cut, statistics: result.statistics, occupancy: result.occupancy } }); }),
      this.readSettings(id, current),
    ]);
  }
  async loadStatistics(id: string) {
    const scope = this.scope(id);
    if (!scope?.current() || this.port.state().views[id]?.passiveHistory !== 'observing') return;
    const admission = await this.port.admit(id, scope.current);
    if (admission && admission.current()) await this.readMetadata(id, admission.current);
  }
  loadEarlierPreview(id: string) { return this.pagePreview(id, 'older'); }
  loadLaterPreview(id: string) { return this.pagePreview(id, 'newer'); }
  private async pagePreview(id: string, direction: 'older' | 'newer'): Promise<void> {
    const view = this.port.state().views[id], preview = view?.preview;
    if (!preview || preview.history.loading || !isDurableColdRead(view)) return;
    const { window, page } = preview.history;
    const at: ConversationWindowAt | undefined = direction === 'older'
      ? page.next_cursor != null ? { type: 'older', before: page.next_cursor, cut: window?.cut ?? page.source_cut?.read } : undefined
      : window?.newer_cursor != null ? { type: 'newer', after: window.newer_cursor, cut: window.cut } : undefined;
    if (!at) return;
    const scope = this.scope(id); if (!scope || preview.conversationId !== scope.conversation) return;
    const epoch = preview.history.epoch, node = scope.node;
    const current = () => scope.current() && this.port.state().views[id]?.preview?.conversationId === scope.conversation
      && this.port.state().views[id]?.preview?.history.epoch === epoch;
    this.port.setSession(id, { preview: { ...preview, history: { ...preview.history, loading: true, error: undefined } } });
    try {
      const admission = await this.port.admit(id, current);
      if (!admission) return;
      const history = await readTranscriptPages(preview.history, at, admission.current, async at => {
        const result = await this.port.request({ method: 'session/history', params: { session_id: id, node_id: node, at, limit: HISTORY_PAGE_SIZE } }, 'session_history', undefined, admission);
        if (result.conversation_id !== preview.conversationId || result.window.cut.conversation_id !== preview.conversationId) throw new Error('Invalid history page.');
        return result.window;
      }, () => preview.history);
      if (history && admission.current() && current()) this.port.setSession(id, { preview: { ...preview, history } });
    } catch (error) {
      if (current()) this.port.setSession(id, { preview: { ...preview, history: { ...preview.history, error: String(error) } } });
    } finally {
      const latest = this.port.state().views[id]?.preview;
      if (current() && latest) this.port.setSession(id, { preview: { ...latest, history: { ...latest.history, loading: false } } });
    }
  }
}
