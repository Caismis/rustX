import { sameTarget } from '../../../protocol/app-server/attachment-identity';
import { randomUuid } from '../../../protocol/app-server/random';
import type { AttachmentTarget, AuxiliarySegment, AuxiliarySubmissionReceipt, AuxiliaryResult } from '../../../protocol/app-server/v90';
import type { AppServerClient } from './app-server';
import { isOutcomeUncertain, RpcFailure } from './errors';
function diagnostic(error: unknown): string {
  if (error instanceof RpcFailure && error.error.data?.kind === 'auxiliary' && error.error.data.reason === 'input_too_large') return 'input_too_large';
  return String(error).slice(0, 512);
}

// Draft retention cannot exceed a whole App Server request. The pipeline
// checks the actual encoded JSON envelope and native admission checks tokens.
const requestBytes = 1_048_576;
const recordBytes = 65_536;
const encoder = new TextEncoder();
function utf8Bytes(text: string): number {
  // TextEncoder would silently replace unpaired UTF-16 surrogates with U+FFFD.
  return /[\uD800-\uDFFF]/u.test(text) ? Infinity : encoder.encode(text).length;
}
function validateQuestion(text: string) {
  if (utf8Bytes(text) > requestBytes) throw new Error('Question must be valid UTF-8 and fit the 1 MiB App Server request.');
}

export type BtwPhase = 'submitting' | 'uncertain' | 'preparing' | 'running' | 'retrying' | 'settling' | 'paged' | 'complete' | 'cancelled' | 'failed' | 'incomplete' | 'unavailable' | 'notAdmitted';
export interface BtwQuestion {
  readonly correlation: string; readonly question: string; readonly phase: BtwPhase;
  readonly receipt?: AuxiliarySubmissionReceipt; readonly pendingCall?: string; readonly scope?: string; readonly text: string; readonly request?: string;
  readonly attempt?: number; readonly frontier: number; readonly complete: boolean; readonly settled?: boolean;
  readonly page?: number; readonly pages?: number;
  readonly diagnostic?: string; readonly cancelling?: boolean;
}
interface Entry { question: BtwQuestion; target: AttachmentTarget; authority?: string; readFailed?: boolean; }
interface Draft { text: string; target: AttachmentTarget; authority?: string; }
/** Sixteen bounded question/draft slots per client, including hidden views.
 * Each slot holds at most one submitted input, one memory-only draft and
 * one record of provisional or retained output. Pages replace one another.
 * At most one visible owner may poll; it holds one bounded response at a time.
 * Closing releases observation only. No path retries an uncertain submission. */
export class AuxiliaryQuestions {
  private entries = new Map<string, Entry>();
  private drafts = new Map<string, Draft>();
  private listeners = new Set<() => void>();
  private viewing?: { key: string; target: AttachmentTarget; current(): boolean; abort: AbortController };
  private reading?: Promise<void>;
  constructor(private client: AppServerClient) {
    const unsubscribe = client.subscribe(() => {
      const state = client.getSnapshot();
      let changed = false;
      for (const [key, draft] of this.drafts) {
        const target = state.views[draft.target.session_id]?.target;
        if (draft.authority !== state.authorityId || state.views[draft.target.session_id]?.deleting || (target && target.conversation_id !== draft.target.conversation_id)) { this.drafts.delete(key); changed = true; }
      }
      if (changed) this.emit();
    });
    client.onDispose(() => { unsubscribe(); this.viewing?.abort.abort(); this.viewing = undefined; this.entries.clear(); this.drafts.clear(); this.emit(); });
  }
  subscribe = (listener: () => void) => { this.listeners.add(listener); return () => { this.listeners.delete(listener); }; };
  snapshot = (id: string): BtwQuestion | undefined => this.entry(id)?.question;
  draft = (id: string): string => {
    const state = this.client.getSnapshot();
    if (state.views[id]?.target) return this.drafts.get(this.key(id))?.text ?? '';
    const candidates = [...this.drafts.values()].filter(draft => draft.authority === state.authorityId && draft.target.session_id === id);
    return candidates.length === 1 ? candidates[0].text : '';
  };
  setDraft(id: string, text: string) {
    const context = this.context(id), key = this.key(id);
    validateQuestion(text);
    if (!text) this.drafts.delete(key);
    else {
      this.reserve(key);
      this.drafts.set(key, { text, target: context.target, authority: this.client.getSnapshot().authorityId });
    }
    this.emit();
  }
  clearDraft(id: string) {
    for (const [key, draft] of this.drafts) if (draft.target.session_id === id) this.drafts.delete(key);
    this.emit();
  }
  private reserve(key: string) {
    const slots = new Set([...this.entries.keys(), ...this.drafts.keys()]);
    if (!slots.has(key) && slots.size >= 16) throw new Error('Temporary question capacity is full.');
  }
  private key(id: string) { const state = this.client.getSnapshot(); return JSON.stringify([state.authorityId, id, state.views[id]?.target?.conversation_id]); }
  private entry(id: string) {
    const state = this.client.getSnapshot();
    if (state.views[id]?.target) return this.entries.get(this.key(id));
    // Transport loss removes the attachment, not the original correlation.
    // Never choose between different Conversation identities or authorities.
    const candidates = [...this.entries.values()].filter(entry => entry.authority === state.authorityId && entry.target.session_id === id);
    return candidates.length === 1 ? candidates[0] : undefined;
  }
  private emit() { for (const listener of this.listeners) listener(); }
  private set(entry: Entry, patch: Partial<BtwQuestion>) {
    if (!entry.question.receipt && patch.receipt) {
      const key = JSON.stringify([entry.authority, entry.target.session_id, entry.target.conversation_id]);
      // Admission consumes only its exact draft, even while the panel is
      // closed. A delayed receipt cannot erase a newer edit or consume twice.
      if (this.entries.get(key) === entry && this.drafts.get(key)?.text === entry.question.question) this.drafts.delete(key);
    }
    entry.question = { ...entry.question, ...patch }; this.emit();
  }
  private context(id: string) {
    const state = this.client.getSnapshot(), view = state.views[id], target = view?.target, generation = state.generation;
    if (!target || !this.client.hasAuxiliaryAuthority(id)) throw new Error('Auxiliary attachment is unavailable.');
    return { target, current: () => generation === this.client.getSnapshot().generation && sameTarget(target, this.client.getSnapshot().views[id]?.target) && this.client.hasAuxiliaryAuthority(id) };
  }
  observe(id: string): () => void {
    const context = this.context(id), abort = new AbortController();
    this.viewing?.abort.abort();
    const owner = { key: this.key(id), ...context, abort }; this.viewing = owner;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const current = () => this.viewing === owner && context.current() && !abort.signal.aborted;
    const poll = async () => {
      if (!current()) return;
      const entry = this.entry(id);
      if (entry && !entry.readFailed && this.client.getSnapshot().views[id]?.observationState !== 'unavailable' && !entry.question.settled) await this.reconcile(id);
      if (current() && this.client.getSnapshot().views[id]?.observationState !== 'unavailable') timer = setTimeout(() => { void poll(); }, 1000);
    };
    void poll();
    return () => { clearTimeout(timer); abort.abort(); if (this.viewing === owner) this.viewing = undefined; };
  }
  async submit(id: string, text: string): Promise<void> {
    if (!text) throw new Error('Enter a question.');
    validateQuestion(text);
    const old = this.entry(id)?.question;
    if (old && !old.settled) return;
    const context = this.context(id), key = this.key(id), authority = this.client.getSnapshot().authorityId;
    this.reserve(key);
    const entry: Entry = { target: context.target, authority, question: { correlation: randomUuid(), question: text, phase: 'submitting', text: '', frontier: 0, complete: false } };
    this.entries.set(key, entry); this.emit();
    try {
      await this.client.request({ method: 'auxiliary/btw', params: { target: context.target, submission: { correlation: entry.question.correlation, question: text } } }, 'auxiliary_submitted', ({ receipt }) => {
        // Decode-time identity survives a disconnect in response pumping, before
        // the Promise continuation can lose its connection authority.
        if (this.entries.get(key) === entry && receipt.correlation === entry.question.correlation && !entry.question.settled) this.set(entry, { receipt, scope: receipt.scope, ...(['submitting', 'uncertain'].includes(entry.question.phase) ? { phase: 'preparing' as const } : {}) });
      }, context.current);
    } catch (error) {
      if (this.entries.get(key) === entry && !entry.question.receipt && !entry.question.settled) {
        const uncertain = isOutcomeUncertain(error);
        this.set(entry, { phase: uncertain ? 'uncertain' : 'failed', settled: !uncertain, diagnostic: diagnostic(error) });
      }
    }
  }
  reconcile(id: string, page = 0): Promise<void> {
    if (this.reading) return this.reading;
    const owner = this.viewing;
    const active = () => !owner || (this.viewing === owner && owner.key === this.key(id) && owner.current() && !owner.abort.signal.aborted);
    const pending = this.read(id, page, active, owner?.abort.signal);
    this.reading = pending;
    void pending.finally(() => { if (this.reading === pending) this.reading = undefined; });
    return pending;
  }
  private async read(id: string, page: number, current: () => boolean, signal?: AbortSignal) {
    const entry = this.entry(id); if (!entry) return;
    const paging = entry.question.phase === 'paged';
    if (entry.question.settled && !paging) return;
    if (!Number.isInteger(page) || page < 0 || page >= (entry.question.pages ?? 1)) return;
    if (!current() || signal?.aborted || !this.client.hasAuxiliaryAuthority(id)) return;
    const context = this.context(id), same = () => current() && context.current() && this.entry(id) === entry && (paging || !entry.question.settled);
    entry.readFailed = false;
    try {
      if (!entry.question.receipt) {
        const { lookup } = await this.client.request({ method: 'auxiliary/submissionLookup', params: { target: context.target, correlation: entry.question.correlation, scope: entry.question.scope ?? null } }, 'auxiliary_submission_lookup', undefined, same, signal);
        if (!same()) return;
        // Original submission evidence may have arrived while this read was
        // pending. A weaker lookup cannot replace that receipt or a rejection.
        if (!entry.question.receipt) {
          if (lookup.state === 'known') this.set(entry, { receipt: lookup.receipt, scope: lookup.receipt.scope, phase: 'preparing' });
          else { if (lookup.state === 'pending') this.set(entry, { scope: lookup.scope, ...(lookup.call_id ? { pendingCall: lookup.call_id } : {}) }); this.set(entry, { phase: lookup.state === 'confirmed_not_admitted' ? 'notAdmitted' : lookup.state === 'pending' ? 'preparing' : 'uncertain', settled: lookup.state === 'confirmed_not_admitted' }); return; }
        }
      }
      const receipt = entry.question.receipt!;
      const { status } = await this.client.request({ method: 'auxiliary/status', params: { target: context.target, call_id: receipt.call_id } }, 'auxiliary_status', undefined, same, signal);
      if (!same() || status.call_id !== receipt.call_id) return;
      if (status.result === 'retained') {
        const { result } = await this.client.request({ method: 'auxiliary/result', params: { target: context.target, call_id: receipt.call_id, page } }, 'auxiliary_result', undefined, same, signal);
        if (!same()) return;
        if (result) { this.acceptResult(entry, result, page); return; }
      }
      if (paging || !status.executing) this.set(entry, { phase: 'unavailable', settled: true, diagnostic: undefined });
      else if (status.inference_stopped || status.outcome) this.set(entry, { phase: 'settling' });
      else if (!entry.question.request) this.set(entry, { phase: 'preparing' });
    } catch (error) {
      if (same()) { entry.readFailed = true; this.set(entry, { phase: paging ? 'paged' : entry.question.receipt ? 'incomplete' : 'uncertain', diagnostic: diagnostic(error) }); }
    }
  }
  private acceptResult(entry: Entry, result: AuxiliaryResult, page: number) {
    const previous = entry.question, value = result.value;
    if (result.call_id !== previous.receipt?.call_id || previous.complete) return;
    if (value.kind === 'rejected' && !previous.settled) {
      this.set(entry, { phase: value.reason === 'cancelled' ? 'cancelled' : 'failed', settled: true, diagnostic: value.reason });
      return;
    }
    if (result.execution !== 'completed' || !result.final_request_id || (value.kind !== 'btw' && value.kind !== 'btw_page')
      || utf8Bytes(value.text) > recordBytes || encoder.encode(JSON.stringify(result)).length > recordBytes) throw new Error('Invalid temporary answer.');
    const answer = { text: value.text, request: result.final_request_id, settled: true, diagnostic: undefined };
    if (value.kind === 'btw_page') {
      if (!value.text || value.page !== page || !Number.isSafeInteger(value.pages) || value.pages <= page
        || (previous.settled && (previous.request !== answer.request || previous.pages !== value.pages))) throw new Error('Temporary answer page changed.');
      this.set(entry, { ...answer, phase: 'paged', complete: false, page, pages: value.pages });
    } else if (!previous.settled) {
      this.set(entry, { ...answer, phase: 'complete', complete: true });
    }
  }
  segment(target: AttachmentTarget, segment: AuxiliarySegment) {
    const entry = this.entry(target.session_id), owner = this.viewing;
    if (!entry || !owner || owner.key !== this.key(target.session_id) || !owner.current() || !sameTarget(owner.target, target) || entry.question.settled || entry.question.receipt?.call_id !== segment.call_id) return;
    const previous = entry.question;
    if (segment.kind === 'reset') {
      if (previous.attempt !== undefined && segment.attempt <= previous.attempt) return;
      this.set(entry, { request: segment.request_id, attempt: segment.attempt, frontier: 0, text: '', phase: previous.request ? 'retrying' : 'running', diagnostic: undefined });
    } else {
      if (previous.phase === 'incomplete') return;
      const bytes = utf8Bytes(segment.text);
      if (previous.request !== segment.request_id || previous.attempt !== segment.attempt || segment.start !== String(previous.frontier) || segment.end !== String(previous.frontier + bytes) || bytes === 0 || bytes > 1024 || previous.frontier + bytes > recordBytes) { this.set(entry, { phase: 'incomplete' }); return; }
      this.set(entry, { text: previous.text + segment.text, frontier: previous.frontier + bytes, phase: 'running' });
    }
  }
  async cancel(id: string) {
    const entry = this.entry(id), call = entry?.question.receipt?.call_id ?? entry?.question.pendingCall; if (!entry || !call || entry.question.cancelling) return;
    const context = this.context(id); this.set(entry, { cancelling: true });
    try { await this.client.request({ method: 'auxiliary/cancel', params: { target: context.target, call_id: call } }, 'auxiliary_cancelled', undefined, context.current); }
    finally { if (this.entry(id) === entry) this.set(entry, { cancelling: false }); }
  }
}
