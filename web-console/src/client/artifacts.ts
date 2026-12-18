import type { AppServerClient } from './app-server';
import { sameTarget } from '../../../protocol/app-server/attachment-identity';
import { archiveDownloadUrl } from '../../../protocol/app-server/download';
import type { ArtifactContinuation } from '../../../protocol/app-server/v100';
import { FILE_PREVIEW_LIMITS } from '../../shared/file-preview.ts';
import { downloadArchive } from './session-export';

export const ARTIFACT_CHUNK_BYTES = 64 * 1024;
export const ARTIFACT_MAX_TRANSFERS = 2;
export const ARTIFACT_MAX_URLS = 16;

function decode(data: string) {
  if (data.length > Math.ceil(ARTIFACT_CHUNK_BYTES / 3) * 4) throw new Error('Artifact chunk exceeds 64 KiB');
  const decoded = atob(data);
  if (decoded.length > ARTIFACT_CHUNK_BYTES) throw new Error('Artifact chunk exceeds 64 KiB');
  return Uint8Array.from(decoded, c => c.charCodeAt(0));
}

/** Per-view transfer slots cover all pages, including the final publication check. */
export class ArtifactResources {
  private urls = new Set<string>();
  private active = 0;
  private disposed = false;
  constructor(private client: AppServerClient, private sessionId: string, private agentId?: string) {}
  private async transfer<T>(id: string, consume: (bytes: Uint8Array<ArrayBuffer>) => T, signal?: AbortSignal, agentId = this.agentId,
    download?: { name: string; current: () => boolean; save: (url: string) => T }): Promise<T> {
    if (this.disposed) throw new Error('Obsolete artifact view');
    if (this.active >= ARTIFACT_MAX_TRANSFERS || this.urls.size + this.active >= ARTIFACT_MAX_URLS) throw new Error('Artifact capacity reached; close a preview and retry.');
    const target = this.client.target(this.sessionId);
    const { authorityRevision, dialOrigin } = this.client.getSnapshot();
    const current = () => !this.disposed && !signal?.aborted && (!download || download.current())
      && authorityRevision === this.client.getSnapshot().authorityRevision
      && sameTarget(this.client.getSnapshot().views[this.sessionId]?.target, target);
    const check = () => { if (!current()) throw new Error('Obsolete artifact response'); };
    const request = (continuation?: ArtifactContinuation) => {
      const params = { target, artifact_id: id, ...(continuation && { continuation }) };
      return agentId ? { method: 'agent/artifactRead' as const, params: { ...params, agent_id: agentId } }
        : { method: 'artifact/read' as const, params };
    };
    this.active++;
    try {
      check();
      const first = await this.client.request(request(), 'artifact_bytes', undefined, current);
      check();
      const head = decode(first.data);
      if (!first.page) return consume(head);
      const { version, bytes, offset } = first.page;
      if (offset !== '0' || !/^[a-f0-9]{64}$/.test(version) || !/^[1-9]\d{0,19}$/.test(bytes)
        || BigInt(bytes) <= BigInt(ARTIFACT_CHUNK_BYTES) || head.length !== ARTIFACT_CHUNK_BYTES) throw new Error('Invalid artifact page');
      if (download) {
        if (!dialOrigin) throw new Error('No App Server connected');
        const result = await this.client.request(request({ version, offset, download_name: download.name }), 'artifact_download', undefined, current);
        check();
        return download.save(archiveDownloadUrl(result.download, dialOrigin));
      }
      if (BigInt(bytes) > BigInt(FILE_PREVIEW_LIMITS.fileBytes)) throw new Error('Artifact exceeds preview budget. Download the original instead.');
      const body = new Uint8Array(Number(bytes));
      body.set(head);
      for (let position = head.length; position < body.length;) {
        const offset = String(position);
        const next = await this.client.request(request({ version, offset }), 'artifact_bytes', undefined, current);
        check();
        if (next.page?.version !== version || next.page.offset !== offset || next.page.bytes !== bytes) throw new Error('Artifact source changed');
        const chunk = decode(next.data);
        if (chunk.length !== Math.min(ARTIFACT_CHUNK_BYTES, body.length - position)) throw new Error('Incomplete artifact page');
        body.set(chunk, position);
        position += chunk.length;
      }
      return consume(body);
    } finally { this.active--; }
  }
  read(id: string, mimeType?: string): Promise<string> {
    return this.transfer(id, bytes => {
      const url = URL.createObjectURL(new Blob([bytes], { type: safeArtifactMime(mimeType) }));
      this.urls.add(url);
      return url;
    });
  }
  readBytes(id: string, signal: AbortSignal, agentId = this.agentId): Promise<Uint8Array<ArrayBuffer>> {
    signal.throwIfAborted();
    return this.transfer(id, bytes => bytes, signal, agentId);
  }
  download(id: string, name: string, signal: AbortSignal, current: () => boolean, agentId = this.agentId): Promise<void> {
    const save = (url: string) => downloadArchive(url, name);
    return this.transfer(id, bytes => {
      const url = URL.createObjectURL(new Blob([bytes], { type: 'application/octet-stream' }));
      try { save(url); } finally { URL.revokeObjectURL(url); }
    }, signal, agentId, { name, current, save });
  }
  release(url: string) { if (this.urls.delete(url)) URL.revokeObjectURL(url); }
  dispose() { this.disposed = true; for (const url of this.urls) URL.revokeObjectURL(url); this.urls.clear(); }
}

/** Only inert media/text MIME values from typed metadata; never filename inference.
 * Empty MIME lets Chromium decode semantic images directly from bounded bytes. */
export function safeArtifactMime(mimeType?: string): string {
  return mimeType && /^(image\/(png|jpeg|gif|webp|avif|bmp)|text\/plain|application\/(pdf|octet-stream))$/i.test(mimeType) ? mimeType : '';
}
