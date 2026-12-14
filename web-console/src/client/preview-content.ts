/** A logical tab owns content and the physical read barrier; mounted bodies own
 * only renderer resources. Abort retires publication, never an operation slot. */
import { WorkspaceHostError, fileSourceFailure } from '../../shared/workspaces/host';
import type { GeometrySource, GeometrySourceConsumer } from '../../shared/geometry-source';
import type { PreviewObservation } from '../../shared/file-observation.ts';
import { FILE_PREVIEW_LIMITS, isFileData, type NativeStepPreviewTiming } from '../../shared/file-preview';
export interface PreviewTextPage { text: string; version: string; offset: number; lines: number; eof: boolean }
export interface PreviewBytes { data: Uint8Array<ArrayBuffer>; version: string; nativeStep?: NativeStepPreviewTiming }
export type PreviewLoadMode = 'pages' | 'bytes' | 'geometry' | 'docx' | 'pptx';
export interface PreviewReader {
  current(): boolean;
  immutable: boolean;
  page(offset: number, signal: AbortSignal): Promise<PreviewTextPage>;
  bytes(signal: AbortSignal, mode: 'bytes' | 'geometry'): Promise<PreviewBytes>;
  geometry?(signal: AbortSignal, consumer: GeometrySourceConsumer): Promise<{ version: string }>;
  document(extension: 'docx' | 'pptx', signal: AbortSignal): Promise<PreviewBytes>;
  observe?(signal: AbortSignal, changed: () => void): Promise<PreviewObservation>;
  probe(signal: AbortSignal): Promise<string>;
}
export interface PreviewContentSnapshot {
  revision: number; mode?: PreviewLoadMode; loading: boolean;
  text?: string; data?: Uint8Array<ArrayBuffer>; source?: GeometrySource; version?: string;
  nativeStep?: NativeStepPreviewTiming;
  page?: PreviewTextPage; error?: unknown; failedOffset?: number; loadedLines: number;
}
type Intent = { kind: 'read'; offset: number } | { kind: 'validate' };
function windowStart(line: number) {
  const size = FILE_PREVIEW_LIMITS.pageLines;
  return Math.floor((Math.max(1, line) - 1) / size) * size + 1;
}
const INACTIVE_BYTES = 64 * 1024 * 1024;
export class PreviewContentOwner {
  private state: PreviewContentSnapshot = { revision: 0, loading: false, loadedLines: 0 };
  private saved?: PreviewContentSnapshot;
  private listeners = new Set<() => void>();
  private epoch = 0;
  private active?: Promise<void>;
  private activeIntent?: Intent;
  private resume?: Intent;
  private controller?: AbortController;
  private pending?: Intent;
  private wantedLines = 0;
  private closed = false;
  private visible = false;
  private observation?: PreviewObservation;
  private lifetime = new AbortController();
  private retirement: Promise<void> = Promise.resolve();
  private observedVersion?: string;
  private geometryConsumed = false;
  private streamComplete = false;
  constructor(private readonly reader: PreviewReader) {}
  subscribe = (listener: () => void) => { this.listeners.add(listener); return () => { this.listeners.delete(listener); }; };
  getSnapshot = () => this.state;
  get automaticRefresh() { return this.state.mode !== 'geometry' && (this.reader.immutable || this.reader.observe !== undefined); }
  get retired() { return this.closed; }
  get retainedBytes() { const value = this.saved ?? this.state; return (value.data?.byteLength ?? 0) + (value.text?.length ?? 0) * 2; }
  /** A large raw copy cannot fit the inactive cache. Relinquish it to the
   * admitted import, keeping only this object's copy identity until hiding.
   * Original Download has its own independently authorized read. */
  takeGeometryBytes(data: Uint8Array<ArrayBuffer>): Uint8Array<ArrayBuffer> | undefined {
    if (!this.visible || this.closed || !this.reader.current() || this.state.mode !== 'geometry' || this.state.data !== data
      || data.byteLength <= INACTIVE_BYTES || data.byteOffset !== 0 || data.byteLength !== data.buffer.byteLength) return;
    const owned = structuredClone(data, { transfer: [data.buffer] });
    this.geometryConsumed = true; return owned;
  }
  releaseGeometryBytes(data: Uint8Array<ArrayBuffer>): boolean { return this.takeGeometryBytes(data) !== undefined; }
  private publish(patch: Partial<PreviewContentSnapshot>) { this.state = { ...this.state, ...patch }; this.notify(); }
  private notify() { this.listeners.forEach(listener => listener()); }
  activate() {
    if (this.closed || this.visible) return;
    if (!this.reader.current()) { this.dispose(); return; }
    this.visible = true;
    // A previously hidden payload is never exposed until current authority and
    // version are rechecked. A live watch alone is not permission to reuse it.
    if (this.state.mode && (!this.reader.immutable && this.reader.observe || this.state.mode === 'geometry')) {
      this.saved ??= this.state;
      this.state = { revision: this.state.revision, mode: this.state.mode, loading: true, loadedLines: 0 };
      this.pending = { kind: 'validate' }; this.notify(); this.drain();
    }
  }
  deactivate() {
    if (!this.visible) return;
    this.visible = false; this.epoch++; this.pending = undefined; this.resume = undefined; this.controller?.abort();
    if (!this.observation) this.retireObservation();
    this.publish({ loading: false });
    // Mounted parked bodies keep their renderer. Actual unmount retains only
    // the validated raw copy that fits the existing inactive content cache.
    if (this.geometryConsumed || this.state.mode === 'geometry' && !(this.saved ?? this.state).data) this.evict();
    if (!this.reader.immutable && !this.reader.observe && this.state.mode !== 'geometry') this.evict();
  }
  private current(epoch: number) { return !this.closed && this.visible && this.reader.current() && this.epoch === epoch; }
  private async replayGeometry(source: GeometrySource, consumer: GeometrySourceConsumer, signal: AbortSignal) {
    const revision = this.state.revision, version = this.state.version, bytes = this.state.data?.byteLength;
    if (bytes === undefined || version === undefined) throw new Error('obsolete');
    const current = () => !this.closed && this.visible && this.reader.current() && !signal.aborted
      && this.state.source === source && this.state.revision === revision && this.streamComplete
      && this.state.version === version && this.state.data?.byteLength === bytes;
    const check = () => { signal.throwIfAborted(); if (!current()) throw new Error('obsolete'); };
    check();
    await consumer.start({ bytes, version });
    for (let offset = 0; offset < bytes; offset += FILE_PREVIEW_LIMITS.pageBytes) {
      check();
      // Read the cache through the owner for every page. The source object and
      // suspended replay never retain a complete raw buffer after eviction.
      const page = this.state.data!.slice(offset, Math.min(bytes, offset + FILE_PREVIEW_LIMITS.pageBytes));
      await consumer.chunk(page, offset);
    }
    check();
    return { version };
  }
  ensure(mode: PreviewLoadMode, wantedLines = 0) {
    if (!this.visible || !this.reader.current() || this.closed) return;
    if (this.state.mode !== mode) {
      this.wantedLines = mode === 'pages' && Number.isSafeInteger(wantedLines) ? Math.max(0, wantedLines) : 0;
      // A fresh geometry read authorizes each physical range itself. Establish
      // its watch after the complete copy instead of delaying the first coarse
      // picture on observation-channel/native-registration handshakes.
      this.reset(mode, mode !== 'geometry' && !this.observation && !!this.reader.observe); return;
    }
    if (mode === 'pages' && Number.isSafeInteger(wantedLines) && wantedLines > 0) this.wantedLines = wantedLines;
    if (this.state.error !== undefined || this.pending || this.active && !this.controller?.signal.aborted) return;
    if (this.state.text !== undefined || this.state.data !== undefined || this.state.source !== undefined) this.pending = this.missingPage();
    else this.pending = { kind: 'read', offset: windowStart(this.wantedLines) };
    if (this.pending) { this.publish({ loading: true }); this.drain(); }
  }
  private missingPage(): Intent | undefined {
    const { mode, page, loadedLines, error } = this.state;
    if (mode !== 'pages' || !page || error !== undefined) return;
    const start = windowStart(this.wantedLines);
    if (this.wantedLines && (this.wantedLines < page.offset || start > loadedLines && !page.eof)) return { kind: 'read', offset: start };
    if (!page.eof && loadedLines < this.wantedLines) return { kind: 'read', offset: loadedLines + 1 };
  }
  refresh() {
    if (!this.visible || !this.reader.current() || this.closed || !this.state.mode) return;
    this.wantedLines = Math.max(this.wantedLines, this.state.loadedLines, this.saved?.loadedLines ?? 0); this.reset(this.state.mode, !this.observation && !!this.reader.observe);
  }
  private reset(mode: PreviewLoadMode, validate = false) {
    this.geometryConsumed = false; this.streamComplete = false;
    this.epoch++; this.controller?.abort(); this.saved = undefined; this.resume = undefined;
    this.pending = validate ? { kind: 'validate' } : { kind: 'read', offset: windowStart(this.wantedLines) };
    this.state = { revision: this.state.revision + 1, mode, loading: true, loadedLines: 0 };
    this.notify(); this.drain();
  }
  /** Hints revoke publication immediately. Equal-version hints can reuse the
   * already loaded window after an authorized probe, without a content reread. */
  invalidate = () => {
    if (this.closed) return;
    if (this.activeIntent?.kind === 'read' && this.state.text !== undefined) this.resume ??= this.activeIntent;
    this.epoch++; this.controller?.abort();
    if (!this.visible) {
      // Version hints do not revoke a completed geometry copy. Reactivation
      // probes authority; terminal observation loss still evicts the copy.
      if (this.state.mode !== 'geometry' || !(this.saved ?? this.state).data && !(this.saved ?? this.state).source) this.evict();
      return;
    }
    if (this.state.source && !this.streamComplete) {
      this.saved = undefined; this.state = { revision: this.state.revision + 1, mode: this.state.mode, loading: true, loadedLines: 0 };
    } else this.saved ??= this.state;
    this.wantedLines = Math.max(this.wantedLines, this.saved?.loadedLines ?? 0);
    this.state = { ...this.state, loading: true };
    this.pending = { kind: 'validate' }; this.notify(); this.drain();
  };
  previous() {
    const start = this.state.page?.offset;
    if (!start || start === 1 || !this.visible || !this.reader.current() || this.state.loading) return;
    this.pending = { kind: 'read', offset: windowStart(start - 1) };
    this.publish({ loading: true, error: undefined, failedOffset: undefined }); this.drain();
  }
  more() {
    if (!this.visible || !this.reader.current() || this.state.mode !== 'pages' || !this.state.page || this.state.page.eof || this.state.loading) return;
    this.pending = { kind: 'read', offset: this.state.page.offset + this.state.page.lines };
    this.publish({ loading: true, error: undefined, failedOffset: undefined }); this.drain();
  }
  retry() {
    if (!this.reader.current() || this.state.loading) return;
    if (this.state.failedOffset && this.state.text !== undefined) {
      this.pending = { kind: 'read', offset: this.state.failedOffset };
      this.publish({ loading: true, error: undefined, failedOffset: undefined }); this.drain();
    } else this.refresh();
  }
  private drain() {
    const mode = this.state.mode, intent = this.pending;
    if (this.active || !this.visible || !this.reader.current() || !mode || !intent || this.closed) return;
    this.pending = undefined;
    const epoch = this.epoch, controller = new AbortController(); this.controller = controller;
    this.activeIntent = intent;
    const operation = (async () => {
      try {
        if (intent.kind === 'validate') {
          let version: string;
          if (!this.observation && this.reader.observe) {
            await this.retirement;
            if (!this.current(epoch)) return;
            const lifetime = this.lifetime;
            const observation = await this.reader.observe(lifetime.signal, this.invalidate);
            if (this.closed || this.lifetime !== lifetime || lifetime.signal.aborted) { await observation.close(); return; }
            this.observation = observation; version = observation.version;
            void observation.done.then(() => {
              if (this.observation !== observation || this.closed) return;
              this.observation = undefined; this.epoch++; this.controller?.abort(); this.pending = undefined;
              this.saved = undefined; this.evict(); this.publish({ error: new Error('File observation unavailable') });
            });
          } else version = await this.reader.probe(controller.signal);
          if (!this.current(epoch)) return;
          const saved = this.saved; this.saved = undefined;
          const previousVersion = saved?.version && saved.mode !== 'docx' && saved.mode !== 'pptx' ? saved.version : this.observedVersion;
          this.observedVersion = version;
          if (saved && (previousVersion === version || mode === 'geometry' && (saved.data !== undefined || saved.source !== undefined))
            && (saved.error !== undefined || saved.text !== undefined || saved.data !== undefined || saved.source !== undefined)) {
            this.state = saved;
            this.pending = this.resume ?? this.missingPage(); this.resume = undefined;
            this.state = { ...saved, loading: this.pending !== undefined }; this.notify();
          } else {
            this.resume = undefined;
            this.state = { revision: this.state.revision + 1, mode, loading: true, loadedLines: 0 };
            this.pending = { kind: 'read', offset: windowStart(this.wantedLines) }; this.notify();
          }
          return;
        }
        if (mode === 'geometry' && this.reader.geometry) {
          let attach: ((consumer: GeometrySourceConsumer) => void) | undefined, rejectAttach: ((error: unknown) => void) | undefined;
          const attached = new Promise<GeometrySourceConsumer>((resolve, reject) => { attach = resolve; rejectAttach = reject; });
          let complete!: (result: { version: string }) => void, rejectComplete!: (error: unknown) => void;
          const completion = new Promise<{ version: string }>((resolve, reject) => { complete = resolve; rejectComplete = reject; });
          void completion.catch(() => {});
          const aborted = () => rejectAttach?.(controller.signal.reason);
          controller.signal.addEventListener('abort', aborted, { once: true });
          let consumerSignal: AbortSignal | undefined;
          const source: GeometrySource = { consume: (consumer, signal) => {
            if (this.state.source !== source || this.closed || !this.visible || !this.reader.current()) return Promise.reject(new Error('obsolete'));
            if (this.streamComplete && this.state.data !== undefined) return this.replayGeometry(source, consumer, signal);
            if (consumerSignal || !this.current(epoch)) return Promise.reject(new Error('obsolete'));
            const start = attach;
            if (!start) return Promise.reject(new Error('obsolete'));
            consumerSignal = signal; attach = undefined;
            const abort = () => controller.abort(signal.reason);
            signal.addEventListener('abort', abort, { once: true });
            if (signal.aborted) abort(); else start(consumer);
            return completion.finally(() => signal.removeEventListener('abort', abort));
          } };
          this.streamComplete = false; this.publish({ source });
          let cache: Uint8Array<ArrayBuffer> | undefined, metadata: { bytes: number; version: string } | undefined, received = 0;
          try {
            const consumer = await attached;
            const result = await this.reader.geometry(controller.signal, {
              start: async value => {
                if (metadata || !Number.isSafeInteger(value.bytes) || value.bytes < 0 || typeof value.version !== 'string' || !value.version) throw new Error('malformed');
                if (value.bytes > FILE_PREVIEW_LIMITS.geometryBytes) throw new WorkspaceHostError('too_large', 'too_large');
                metadata = { bytes: value.bytes, version: value.version };
                if (value.bytes <= INACTIVE_BYTES) cache = new Uint8Array(value.bytes);
                await consumer.start(value);
              },
              chunk: async (data, offset) => {
                if (!metadata || !isFileData(data) || offset !== received || data.byteLength > FILE_PREVIEW_LIMITS.pageBytes || received + data.byteLength > metadata.bytes) throw new Error('malformed');
                cache?.set(data, offset); received += data.byteLength;
                await consumer.chunk(data, offset);
              },
            });
            if (!this.current(epoch)) throw controller.signal.reason ?? new Error('obsolete');
            if (!metadata || received !== metadata.bytes) throw new Error('malformed');
            if (result.version !== metadata.version) throw new WorkspaceHostError('Geometry source changed during read', 'source_changed');
            this.streamComplete = true; this.publish({ data: cache, version: result.version, loading: false }); cache = undefined;
            complete(result);
            if (this.reader.observe && !this.observation) { this.saved ??= this.state; this.pending = { kind: 'validate' }; }
          } catch (error) {
            rejectComplete(error);
            // Decoder retirement may stop the read. Its exact cancellation
            // reason is already owned by the viewer, while a physical failure
            // reported during that cancellation still belongs to this owner.
            if (consumerSignal?.aborted && error === consumerSignal.reason) {
              if (this.current(epoch)) this.publish({ loading: false });
              return;
            }
            throw error;
          }
          finally { cache = undefined; attach = undefined; rejectAttach = undefined; controller.signal.removeEventListener('abort', aborted); }
          return;
        }
        if (mode !== 'pages') {
          const result = await (mode === 'geometry' || mode === 'bytes' ? this.reader.bytes(controller.signal, mode) : this.reader.document(mode, controller.signal));
          if (this.current(epoch)) {
            this.publish({ data: result.data, version: result.version, nativeStep: result.nativeStep, loading: mode==='geometry' && !!this.reader.observe && !this.observation });
            if(mode==='geometry' && this.reader.observe && !this.observation){this.saved??=this.state;this.pending={kind:'validate'};}
          }
        } else {
          const page = await this.reader.page(intent.offset, controller.signal);
          if (!this.current(epoch)) return;
          if (this.state.version !== undefined && page.version !== this.state.version) { this.refresh(); return; }
          this.activeIntent = undefined;
          if (page.offset > 1 && !page.lines && !this.state.page) {
            this.wantedLines = 0;
            this.pending = { kind: 'read', offset: 1 };
            return;
          }
          const prior = this.state.page;
          const loadedLines = page.offset + page.lines - 1;
          // Coalesce short reads only within one window. Check before joining so
          // even the temporary strings are bounded by two page payloads.
          const window = prior && page.offset === this.state.loadedLines + 1
            && prior.lines + page.lines <= FILE_PREVIEW_LIMITS.pageLines
            && prior.text.length + 1 + page.text.length <= FILE_PREVIEW_LIMITS.pageBytes
            ? { ...page, offset: prior.offset, lines: prior.lines + page.lines, text: page.lines ? `${prior.text}\n${page.text}` : prior.text }
            : page;
          if (page.eof || prior && page.offset <= prior.offset || loadedLines >= this.wantedLines) this.wantedLines = loadedLines;
          if (!page.eof && loadedLines < this.wantedLines) this.pending = { kind: 'read', offset: loadedLines + 1 };
          this.publish({ text: window.text, version: page.version, page: window, loadedLines, loading: !!this.pending });
        }
      } catch (error) {
        if (this.current(epoch)) {
          if (intent.kind === 'read' && error instanceof WorkspaceHostError && error.kind === 'source_changed') { this.refresh(); return; }
          // Metadata failure means retained bytes are no longer authorized.
          if (intent.kind === 'validate' || ['authorization_revoked', 'source_missing', 'source_unavailable', 'source_changed', 'obsolete'].includes(fileSourceFailure(error) ?? '')) {
            this.saved = undefined; this.resume = undefined; this.wantedLines = 0; this.state = { revision: this.state.revision + 1, mode, loading: false, loadedLines: 0 };
          }
          this.publish({ error, failedOffset: intent.kind === 'read' ? intent.offset : undefined, loading: false });
        }
      }
    })();
    this.active = operation;
    void operation.finally(() => { if (this.active === operation) { this.active = undefined; this.activeIntent = undefined; this.controller = undefined; this.drain(); } });
  }
  evict() {
    this.geometryConsumed = false; this.streamComplete = false;
    this.saved = undefined; this.resume = undefined;
    if (!this.visible) this.retireObservation();
    this.state = { revision: this.state.revision + 1, mode: this.state.mode, loading: false, loadedLines: 0 }; this.notify();
  }
  private retireObservation() {
    const observation = this.observation; this.observation = undefined;
    this.lifetime.abort(); this.lifetime = new AbortController();
    this.retirement = Promise.all([this.retirement, observation?.close()]).then(() => {});
    void this.retirement.catch(() => {});
  }
  dispose() {
    if (this.closed) return;
    this.closed = true; this.visible = false; this.epoch++; this.pending = undefined;
    this.controller?.abort(); this.retireObservation(); this.evict();
  }
}
/** Shared by all retained Sessions. Active renderers have separate budgets. */
export class PreviewContentCache {
  private inactive = new Map<PreviewContentOwner, () => void>();
  retain(owner: PreviewContentOwner) {
    this.release(owner);
    if (owner.retired) return;
    this.inactive.set(owner, owner.subscribe(() => this.trim())); this.trim();
  }
  release(owner: PreviewContentOwner) { this.inactive.get(owner)?.(); this.inactive.delete(owner); }
  private trim() {
    let bytes = [...this.inactive.keys()].reduce((sum, entry) => sum + entry.retainedBytes, 0);
    for (const entry of this.inactive.keys()) {
      if (this.inactive.size <= 8 && bytes <= INACTIVE_BYTES) break;
      bytes -= entry.retainedBytes; this.release(entry); entry.evict();
    }
  }
}
