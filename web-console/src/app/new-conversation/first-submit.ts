import type { ComposerSubmission, InputAcceptance } from '../composer/draft';
import { UploadFailure, uploadFailureState } from '../../client/uploads';
import { uploadOperationId } from '../../../../protocol/app-server/upload';
import { isOutcomeUncertain } from '../../client/errors';
import { WorkspaceHostError } from '../../../shared/workspaces/host';
import type { AppServerClient } from '../../client/app-server';
import type { SessionModelConfig, UploadReceipt, UploadOutcome } from '../../../../protocol/app-server/v109';

export interface FirstDraft { submission?: ComposerSubmission; workspaceId: string; workspaceAuthority?: string; text: string; files: readonly File[]; attachmentIds?: readonly string[]; model?: SessionModelConfig }
export interface CreatedSession { id: string; node: string; conversation: string; diagnostic?: string }
export interface FirstSubmitPort {
  current(): boolean;
  /** Hard-identity fences only: still true while transient attach/socket churn is allowed to settle inside the flow. */
  viable?(): boolean;
  /** Observe the already requested attachment without acquiring another claim. */
  readExisting?(id: string): Promise<CreatedSession>;
  create(draft: FirstDraft, acknowledged: (session: CreatedSession) => void): Promise<CreatedSession>;
  /** Called once, after Session ownership is published, before continuation. */
  handoff(session: CreatedSession): void;
  attach(session: CreatedSession): Promise<void>;
  upload(session: CreatedSession, file: File, acknowledged: (receipt: UploadReceipt) => void, operation?: string): Promise<UploadReceipt>;
  status?(session: CreatedSession, operation: string): Promise<UploadOutcome>;
  send(session: CreatedSession, draft: FirstDraft, receipts: readonly UploadReceipt[], acknowledged: (acceptance: InputAcceptance) => void, rejected?: (reason?: string) => void): Promise<void>;
}
export type FirstSubmitPhase = 'creating' | 'attaching' | 'uploading' | 'admitting' | 'admitted' | 'rejected' | 'failed' | 'uncertain' | 'discarded' | 'paused';
export interface FirstSubmission {
  readonly binding: string;
  readonly authority: number;
  readonly draft: FirstDraft;
  readonly session?: CreatedSession;
  /** Known display identity while its native attachment is still pending. */
  readonly existingSessionId?: string;
  readonly receipts: readonly UploadReceipt[];
  readonly operations: readonly string[];
  readonly attachmentIds: readonly string[];
  /** Display metadata only; admission releases the actual File references. */
  readonly attachments: readonly { id: string; name: string; type: string; size: number }[];
  readonly acceptedMessageId?: string;
  readonly phase: FirstSubmitPhase;
  readonly failedPhase?: FirstSubmitPhase;
  readonly uploadIndex?: number;
  readonly error?: unknown;
}
function captureReceipt(value: FirstSubmission, receipt: UploadReceipt) {
  const attachments = value.attachments.map((file, index) =>
    index === value.receipts.length ? { ...file, name: receipt.name } : file);
  return { receipts: [...value.receipts, receipt], attachments };
}

const uncertain = (error: unknown) => isOutcomeUncertain(error) || error instanceof WorkspaceHostError && error.uncertain;
function live(port: FirstSubmitPort) { if (!port.current()) throw new Error('Authority changed. No operation was replayed.'); }

/** One client-lifetime owner of first submissions, indexed by the original draft
 * binding until acknowledgement, then by exact native Conversation. This is local
 * intent, never canonical history or a durable queue. Render only subscribes.
 * No cancellation of promises: their acknowledged facts must still be captured.
 * Fences prevent the *next* dispatch, never erase the previous acknowledgement. */
export class FirstSubmissions {
  private recovery = new Set<FirstSubmission>();
  private drafts = new Map<string, FirstSubmission>();
  private sessions = new Map<string, Map<string | undefined, FirstSubmission>>();
  constructor(private readonly conversation?: (id: string) => string | undefined) {}
  private listeners = new Set<() => void>();
  private disposed = false;
  private authority = 0;
  private detached: readonly FirstSubmission[] = [];
  detachedSnapshot = () => this.detached;
  private refreshDetached() {
    const next = [...this.drafts.values()].filter(value => (value.authority !== this.authority || !value.session && !value.existingSessionId) && !['admitted', 'discarded'].includes(value.phase));
    if (next.length || this.detached.length) this.detached = next;
  }
  /** Replaced endpoints cannot expose an old Session operation under a reused ID. */
  retireAuthority() { this.authority++; this.refreshDetached(); for (const listener of this.listeners) listener(); }
  subscribe = (listener: () => void) => { this.listeners.add(listener); return () => { this.listeners.delete(listener); }; };
  draft = (binding: string) => this.drafts.get(`${this.authority}:${binding}`);
  session = (id: string): FirstSubmission | undefined => {
    const branches = this.sessions.get(`${this.authority}:${id}`);
    if (!branches) return;
    const conversation = this.conversation?.(id);
    if (!conversation && branches.size === 1) return branches.values().next().value;
    return branches.get(conversation);
  };
  private publish(value: FirstSubmission) {
    if (this.disposed) return;
    this.drafts.set(`${value.authority}:${value.binding}`, value);
    const sessionId = value.session?.id ?? value.existingSessionId;
    if (sessionId) {
      const key = `${value.authority}:${sessionId}`;
      const branches = this.sessions.get(key) ?? new Map<string | undefined, FirstSubmission>();
      const conversation = value.session?.conversation ?? value.draft.submission?.conversation?.conversation_id;
      if (conversation && branches.get(undefined)?.binding === value.binding) branches.delete(undefined);
      branches.set(conversation, value);
      this.sessions.set(key, branches);
    }
    this.refreshDetached();
    for (const listener of this.listeners) listener();
  }
  /** Admission and explicit discard release File references. Failed/uncertain
   * intent remains inspectable. Discard is unavailable during an in-flight RPC. */
  discard(value: FirstSubmission) {
    if (!['failed', 'uncertain', 'paused', 'rejected'].includes(value.phase) || this.drafts.get(`${value.authority}:${value.binding}`) !== value) return false;
    this.publish({ ...value, phase: 'discarded', draft: { ...value.draft, text: '', files: [] }, receipts: [], error: undefined });
    return true;
  }
  dispose() {
    this.disposed = true; this.recovery.clear(); this.drafts.clear(); this.sessions.clear(); this.detached = []; this.listeners.clear();
  }
  removeUpload(value: FirstSubmission, id: string) {
    if (!value.session || !['failed', 'uncertain', 'paused'].includes(value.phase)
      || value.phase !== 'paused' && value.failedPhase !== 'uploading' || this.session(value.session.id) !== value) return;
    const index = value.attachmentIds.indexOf(id); if (index < 0) return;
    const resolved = value.phase === 'paused' || index === value.uploadIndex;
    this.publish({ ...value, phase: resolved ? 'paused' : value.phase, failedPhase: resolved ? undefined : value.failedPhase, uploadIndex: resolved ? undefined : value.uploadIndex! - (index < value.uploadIndex! ? 1 : 0),
      draft: { ...value.draft, files: value.draft.files.filter((_, at) => at !== index) },
      attachmentIds: value.attachmentIds.filter((_, at) => at !== index),
      attachments: value.attachments.filter(file => file.id !== id),
      operations: value.operations.filter((_, at) => at !== index),
      receipts: value.receipts.filter((_, at) => at !== index) });
  }
  /** Recovery never creates a Session or admits a turn. Each action addresses
   * the retained exact operation and requires a separate Continue gesture. */
  async recoverUpload(value: FirstSubmission, port: FirstSubmitPort, retry: boolean) {
    if (!value.session || value.uploadIndex === undefined || value.failedPhase !== 'uploading'
      || value.phase !== (retry ? 'failed' : 'uncertain') || this.recovery.has(value)
      || this.session(value.session.id) !== value || !port.current()) return;
    this.recovery.add(value);
    const index = value.uploadIndex;
    let next = { ...value, phase: 'uploading' as FirstSubmitPhase };
    this.publish(next);
    try {
      if (retry) {
        const operations = [...value.operations]; operations[index] = uploadOperationId();
        next = { ...next, operations }; this.publish(next);
        let acknowledged = false;
        const capture = (receipt: UploadReceipt) => { if (!acknowledged) { acknowledged = true; next = { ...next, ...captureReceipt(next, receipt) }; this.publish(next); } };
        const receipt = await port.upload(value.session, value.draft.files[index], capture, operations[index]);
        capture(receipt);
        this.publish({ ...next, phase: 'paused', failedPhase: undefined });
      } else {
        const outcome = await port.status?.(value.session, value.operations[index]);
        if (outcome?.state === 'ready' && outcome.files.length === 1) this.publish({ ...next, ...captureReceipt(next, outcome.files[0].receipt), phase: 'paused', failedPhase: undefined });
        else this.publish({ ...next, phase: outcome?.state === 'absent' || outcome?.state === 'failed' ? 'failed' : 'uncertain' });
      }
    } catch (error) { this.publish({ ...next, phase: next.receipts.length > index ? 'paused' : uploadFailureState(error), failedPhase: next.receipts.length > index ? undefined : 'uploading', error }); }
    finally { this.recovery.delete(value); }
  }
  async continueUploads(value: FirstSubmission, port: FirstSubmitPort) {
    if (!value.session || value.phase !== 'paused' || this.session(value.session.id) !== value || !port.current()) return;
    let next = value;
    const update = (patch: Partial<FirstSubmission>) => { if (this.drafts.get(`${next.authority}:${next.binding}`) !== next) return; next = { ...next, ...patch }; this.publish(next); };
    try {
      for (let index = next.receipts.length; index < next.draft.files.length; index++) {
        update({ phase: 'uploading', uploadIndex: index });
        if (!port.current()) throw new UploadFailure('failed', 'Upload not dispatched');
        let acknowledged = false;
        const capture = (receipt: UploadReceipt) => { if (!acknowledged) { acknowledged = true; update(captureReceipt(next, receipt)); } };
        const receipt = await port.upload(next.session!, next.draft.files[index], capture, next.operations[index]);
        capture(receipt);
      }
      live(port); update({ phase: 'admitting' });
      await port.send(next.session!, next.draft, next.receipts, acceptance => update({ phase: 'admitted', acceptedMessageId: acceptance.message_id, receipts: [], draft: { ...next.draft, text: '', files: [] } }), reason => {
        next.draft.submission?.failed('rejected');
        update({ phase: 'failed', failedPhase: 'admitting', error: reason });
      });
      update({ phase: 'admitted', receipts: [], draft: { ...next.draft, text: '', files: [] } });
    } catch (error) { if (next.phase !== 'admitted' && next.phase !== 'failed') { next.draft.submission?.failed(uncertain(error) ? 'uncertain' : 'unsent'); const captured = next.phase === 'uploading' && next.uploadIndex !== undefined && next.receipts.length > next.uploadIndex; update({ phase: captured ? 'paused' : next.phase === 'uploading' ? uploadFailureState(error) : uncertain(error) ? 'uncertain' : 'failed', failedPhase: captured ? undefined : next.phase, error }); } }
  }
  async submit(binding: string, draft: FirstDraft, port: FirstSubmitPort, sealed?: () => void, rejected?: (files: readonly File[], ids: readonly string[]) => boolean, existingId?: string): Promise<boolean> {
    const previous = this.drafts.get(`${this.authority}:${binding}`);
    if (this.disposed || previous && !['rejected', 'discarded', ...(existingId ? ['admitted'] : [])].includes(previous.phase) || !(existingId && port.viable ? port.viable() : port.current())
      || !existingId && !draft.workspaceId || !draft.text.trim() && !draft.files.length) return false;
    const authority = this.authority;
    const attachmentIds = draft.attachmentIds ?? draft.files.map(() => uploadOperationId());
    let value: FirstSubmission = { authority, binding, existingSessionId: existingId, draft: { ...draft, files: [...draft.files] }, receipts: [], operations: draft.files.map(() => uploadOperationId()), attachmentIds, attachments: draft.files.map((file, index) => ({ id: attachmentIds[index], name: file.name, type: file.type, size: file.size })), phase: existingId ? 'attaching' : 'creating' };
    const update = (patch: Partial<FirstSubmission>) => { const stored = this.drafts.get(`${value.authority}:${value.binding}`); if (stored && stored !== value && stored !== previous) return; value = { ...value, ...patch }; this.publish(value); };
    const current = () => { if (this.disposed) throw new Error('Client disposed'); live(port); };
    update({});
    sealed?.();
    try {
      let handedOff = false;
      let handoffError: unknown;
      const committed = (session: CreatedSession) => {
        if (handedOff) return;
        update({ session, phase: 'attaching' });
        handedOff = true;
        try { if (this.disposed) throw new Error('Client disposed'); if (!existingId) port.handoff(session); }
        catch (error) { handoffError = error; }
      };
      const session = existingId ? await port.readExisting!(existingId) : await port.create(value.draft, committed);
      committed(session);
      if (handoffError) throw handoffError;
      if (session.diagnostic) throw new Error(session.diagnostic);
      current();
      if (!existingId || value.draft.files.length) { await port.attach(session); current(); }
      for (const [uploadIndex, file] of value.draft.files.entries()) {
        update({ phase: 'uploading', uploadIndex });
        try { current(); } catch (error) { throw new UploadFailure('failed', error); }
        let acknowledged = false;
        const capture = (receipt: UploadReceipt) => { if (!acknowledged) { acknowledged = true; update(captureReceipt(value, receipt)); } };
        const receipt = await port.upload(session, file, capture, value.operations[uploadIndex]);
        capture(receipt);
        current();
      }
      update({ phase: 'admitting' }); current();
      const admitted = (acceptance: InputAcceptance) => update({ phase: 'admitted', acceptedMessageId: acceptance.message_id, receipts: [], draft: { ...value.draft, text: '', files: [] } });
      await port.send(session, value.draft, value.receipts, admitted, reason => {
        draft.submission?.failed('rejected');
        update({ phase: 'failed', failedPhase: 'admitting', error: reason });
      });
      update({ phase: 'admitted', receipts: [], draft: { ...value.draft, text: '', files: [] } });
      return true;
    } catch (error) {
      if (value.phase === 'admitted') return true;
      if (value.phase === 'failed') return false;
      const captured = value.phase === 'uploading' && value.uploadIndex !== undefined && value.receipts.length > value.uploadIndex;
      const phase = existingId && !value.session ? 'failed' : captured ? 'paused' : value.phase === 'uploading' ? uploadFailureState(error) : uncertain(error) ? 'uncertain' : value.session ? 'failed' : 'rejected';
      const returned = phase === 'rejected' && rejected?.(value.draft.files, value.attachmentIds);
      update({ phase, failedPhase: captured ? undefined : value.phase, error, ...(returned ? { draft: { ...value.draft, files: [] } } : {}) });
      draft.submission?.failed(uncertain(error) ? 'uncertain' : phase === 'rejected' ? 'rejected' : 'unsent');
      return false;
    }
  }
}

const owners = new WeakMap<AppServerClient, FirstSubmissions>();
/** The application-layer first-submission owner of one client lifetime. The
 * client never composes submissions; it only announces authority replacement
 * and its own disposal, which this owner follows. */
export function firstSubmissions(client: AppServerClient): FirstSubmissions {
  let owner = owners.get(client);
  if (!owner) {
    const created = new FirstSubmissions(id => {
      const view = client.getSnapshot().views[id];
      return view?.nodeConversationId ?? view?.target?.conversation_id ?? view?.snapshot?.conversation_id;
    });
    client.onAuthorityRetired(() => created.retireAuthority());
    client.onDispose(() => created.dispose());
    owners.set(client, created);
    owner = created;
  }
  return owner;
}
