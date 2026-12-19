import { sameSessionFile } from '../../shared/session-file-identity.ts';
import { PARSER_TIMEOUT_MS } from './limits.ts';
import { Worker } from 'node:worker_threads';
import { createHash } from 'node:crypto';
import type { DocumentRequest, DocumentResult } from '../../shared/documents.ts';
import { OfficeConverter } from './converter.ts';
import { FILE_PREVIEW_LIMITS } from '../../shared/file-preview.ts';
import { OfficeSettlementError } from './office-cgroup.ts';
import { OfficePreviewCache } from './cache.ts';

type SourceBytes = { data: Uint8Array; file?: DocumentResult['file']; version?: string };
type OfficeSource = { read: () => Promise<SourceBytes>; probe?: () => Promise<string> };
const digest = (bytes: Uint8Array) => createHash('sha256').update(bytes).digest('hex');
async function waitForWarmup(warming: Promise<void>, signal: AbortSignal): Promise<void> {
  let abort!: () => void;
  try {
    await new Promise<void>((resolve, reject) => {
      abort = () => reject(new Error('obsolete'));
      signal.addEventListener('abort', abort, { once: true });
      void warming.then(resolve, reject);
      if (signal.aborted) abort();
    });
  } finally { signal.removeEventListener('abort', abort); }
}
/** One Host lifetime owns conversion reuse and its bounded successful PDFs. */
export class OfficeDocuments {
  private readonly cache = new OfficePreviewCache();
  private readonly converter = new OfficeConverter();
  private readonly lifetime = new AbortController();
  private readonly tasks = new Set<Promise<DocumentResult>>();
  private disposal?: Promise<void>;
  warm() { return this.converter.warm(); }
  dispose(): Promise<void> {
    this.lifetime.abort(); this.cache.clear();
    return this.disposal ??= (async () => {
      const results = await Promise.allSettled([this.converter.dispose(), ...this.tasks]);
      const failure = results.find(result => result.status === 'rejected' && result.reason instanceof OfficeSettlementError);
      if (failure?.status === 'rejected') throw failure.reason;
    })();
  }
  private run(extension: DocumentRequest['extension'], input: OfficeSource, signal: AbortSignal) {
    this.lifetime.signal.throwIfAborted();
    const work = this.deriveBytes(extension, input, AbortSignal.any([signal, this.lifetime.signal]));
    this.tasks.add(work); void work.finally(() => this.tasks.delete(work)).catch(() => {});
    return work;
  }
  async deriveDocument(request: DocumentRequest, read: () => Promise<SourceBytes>, signal: AbortSignal): Promise<DocumentResult> {
    return this.run(request.extension, { read }, signal);
  }

  /** Workspace paths are admitted by the Host; they never become retained native deliveries. */
  async deriveWorkspaceOffice(extension: 'docx' | 'pptx', read: (mode: 'probe' | 'full') => Promise<{ data: Uint8Array; version: string }>, signal: AbortSignal): Promise<DocumentResult> {
    return this.run(extension, { read: () => read('full'), probe: async () => (await read('probe')).version }, signal);
  }
  private async deriveBytes(extension: DocumentRequest['extension'], input: OfficeSource, signal: AbortSignal): Promise<DocumentResult> {
    const max = FILE_PREVIEW_LIMITS.officeBytes;
    const version = input.probe ? await input.probe() : undefined;
    if (version !== undefined) {
      signal.throwIfAborted();
      const cached = this.cache.getWorkspace(extension, version);
      if (cached) return { digest: cached.digest, preview: { kind: 'pdf', data: Uint8Array.from(cached.pdf) } };
    }
    const source = await input.read();
    signal.throwIfAborted();
    if (version !== undefined && version !== source.version) throw new Error('source_changed');
    if (source.data.byteLength > max) throw new Error('too_large');
    const sourceDigest = digest(source.data);
    const key = `${extension}:${sourceDigest}`;
    const cached = this.cache.get(key, version);
    if (cached) {
      // The fresh authorized snapshot and cache lookup have no intervening await.
      return { digest: sourceDigest, file: source.file, preview: { kind: 'pdf', data: Uint8Array.from(cached) } };
    }
    const bytes = Buffer.from(source.data);
    const warming = this.converter.warm(); void warming.catch(() => {});
    const worker = new Worker(new URL('./worker.ts', import.meta.url), {
      execArgv: [], env: {},
      workerData: { bytes, extension },
      resourceLimits: { maxOldGenerationSizeMb: 64, maxYoungGenerationSizeMb: 16, stackSizeMb: 2 },
    });
    let cleanup = () => {};
    try {
      await new Promise<void>((resolve, reject) => {
        const abort = () => reject(new Error('obsolete'));
        const timer = setTimeout(() => reject(new Error('parser_timeout')), PARSER_TIMEOUT_MS);
        const finish = () => { clearTimeout(timer); signal.removeEventListener('abort', abort); };
        cleanup = finish;
        signal.addEventListener('abort', abort, { once: true });
        worker.once('message', value => { finish(); if (value.error) reject(new Error(value.error)); else resolve(value.result); });
        worker.once('error', () => { finish(); reject(new Error('parser_failure')); });
        worker.once('exit', () => { finish(); reject(new Error('parser_failure')); });
        if (signal.aborted) abort();
      });
    } finally { cleanup(); await worker.terminate(); worker.removeAllListeners(); }
    await waitForWarmup(warming, signal);
    signal.throwIfAborted();
    const revalidate = async () => {
      if (input.probe) {
        const current = await input.probe();
        signal.throwIfAborted();
        if (current !== version) throw new Error('source_changed');
      } else {
        const current = await input.read();
        signal.throwIfAborted();
        if (current.data.byteLength > max) throw new Error('too_large');
        if (!sameSessionFile(current.file, source.file) || current.version !== source.version
          || digest(current.data) !== sourceDigest) throw new Error('source_changed');
      }
    };
    await revalidate();
    signal.throwIfAborted();
    const pdf = await this.converter.render(bytes, extension, signal);
    signal.throwIfAborted();
    await revalidate();
    signal.throwIfAborted();
    this.cache.retain(key, pdf, version);
    return { digest: sourceDigest, file: source.file, preview: { kind: 'pdf', data: Uint8Array.from(pdf) } };
  }
}
