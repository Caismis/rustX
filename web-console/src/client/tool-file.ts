import type { AttachmentTarget, RuntimeClientToolOccurrence } from '../../../protocol/app-server/v104';
import { FILE_PREVIEW_LIMITS, type FileBytes, type FileReadOptions } from '../../shared/file-preview';
import { WorkspaceHostError } from '../../shared/workspaces/host';
import type { ConnectionRequest } from './contracts';
import { RpcFailure } from './errors';

const chunkBytes = 65_536;
const officeChunkBytes = 704 * 1024;
type ToolRead = FileReadOptions | { kind: 'office' };
type ToolFile = { target: AttachmentTarget; occurrence: RuntimeClientToolOccurrence; child_sequence?: number; agent_id?: string; path: string };

interface Cursor { line: number; offset: number; version: string; identity: string }

export function toolFileReader(request: ConnectionRequest, file: ToolFile, current: () => boolean) {
  let next: Cursor | undefined;
  return (read: ToolRead, signal: AbortSignal) => {
    const cursor = read.kind === 'text' && read.offset === next?.line ? next : undefined;
    next = undefined;
    return readToolFile(request, file, read, current, signal, cursor, value => { next = value; });
  };
}

/** Each chunk is read against the same recorded tool occurrence and revision. */
async function readToolFile(request: ConnectionRequest, file: ToolFile, read: ToolRead, current: () => boolean, signal: AbortSignal, cursor: Cursor | undefined, advance: (next: Cursor) => void): Promise<FileBytes> {
  const range = read.kind === 'bytes' ? read.range : undefined;
  const start = cursor?.offset ?? range?.offset ?? 0;
  let version: string | undefined, identity: string | undefined, bytes = 0, offset = start;
  let data: Uint8Array<ArrayBuffer> | undefined;
  let line = cursor?.line ?? 1, written = 0;
  const owned = () => !signal.aborted && current();
  const load = async (offset: number, maxBytes: number) => {
    if (!owned()) throw new Error('obsolete');
    const { chunk } = await request({ method: 'fs/readToolFile', params: { ...file, officePdf: read.kind === 'office' || undefined, offset: String(offset), maxBytes, expectedRevision: version ?? cursor?.version } },
      'file_chunk', undefined, owned, signal).catch(error => {
        if (error instanceof RpcFailure) {
          const detail = error.error.data;
          if (detail?.kind === 'session_file_read' && detail.reason === 'replaced') {
            if (read.kind === 'office') throw new Error('source_changed');
            throw new WorkspaceHostError('source_changed', 'source_changed');
          }
          if (detail?.kind === 'session_file_read' && detail.reason === 'too_large') throw new Error('too_large');
          if (read.kind === 'office' && detail?.kind === 'session_file_read' && detail.reason === 'unavailable') throw new Error('converter_unavailable');
          if (read.kind === 'office' && detail?.kind === 'operation_failed') throw new Error('converter_failure');
          const kind = detail?.kind;
          const code = kind === 'environment_unauthorized' ? 'authorization_revoked'
            : kind === 'environment_resource_not_found' ? 'source_missing'
            : kind === 'stale_attachment' ? 'obsolete'
            : kind === 'environment_capacity_or_conflict' ? 'capacity' : 'source_unavailable';
          throw new WorkspaceHostError(code, code);
        }
        throw error;
      });
    if (!owned()) throw new Error('obsolete');
    const meta = chunk.metadata;
    if (cursor && (meta.revision !== cursor.version || meta.identity !== cursor.identity)) throw new WorkspaceHostError('source_changed', 'source_changed');
    if (!data) {
      bytes = Number(meta.size);
      version = meta.revision;
      identity = meta.identity;
      if (!meta.isFile || !version || !identity || !Number.isSafeInteger(bytes) || bytes < 0) throw new Error('source_unavailable');
      if (read.kind === 'bytes' && !range && bytes > FILE_PREVIEW_LIMITS.fileBytes) throw new Error('too_large');
      if (read.kind === 'office' && bytes > FILE_PREVIEW_LIMITS.convertedPdfBytes) throw new Error('too_large');
      const capacity = read.kind === 'text' ? FILE_PREVIEW_LIMITS.pageBytes + 1 : range?.length ?? bytes;
      data = new Uint8Array(Math.min(capacity, Math.max(0, bytes - start)));
    }
    if (version !== meta.revision || identity !== meta.identity || bytes !== Number(meta.size)) throw new Error('source_changed');
    if (chunk.offset !== String(offset) || chunk.dataBase64.length > Math.ceil(maxBytes / 3) * 4) throw new Error('malformed');
    const part = atob(chunk.dataBase64), end = offset + part.length;
    if (part.length > maxBytes || end > bytes || (end < bytes && (!part.length || chunk.nextOffset !== String(end)))) throw new Error('malformed');
    return { part, data, version: meta.revision, identity: meta.identity };
  };
  if (read.kind === 'office') {
    const { part: first, data: pdf, version } = await load(0, officeChunkBytes);
    if (!first.startsWith('%PDF-')) throw new Error('malformed');
    const copy = (part: string, start: number) => {
      for (let i = 0; i < part.length; i++) pdf[start + i] = part.charCodeAt(i);
    };
    copy(first, 0);
    // Only the first request can convert. Both readers pin the same PDF and
    // write disjoint blocks, with at most two RPCs in flight per preview.
    let next = first.length;
    const fill = async () => {
      while (next < bytes) {
        const start = next;
        next += officeChunkBytes;
        const { part } = await load(start, officeChunkBytes);
        if (part.length !== Math.min(bytes - start, officeChunkBytes)) throw new Error('malformed');
        copy(part, start);
      }
    };
    if (next < bytes) {
      const readers = [fill(), fill()];
      try { await Promise.all(readers); }
      catch (error) {
        next = bytes;
        await Promise.allSettled(readers);
        throw error;
      }
    }
    return { data: pdf, version, bytes, offset: 0, eof: true };
  }
  do {
    const maxBytes = Math.min(chunkBytes, range ? range.length - (offset - start) : chunkBytes);
    const { part } = await load(offset, maxBytes);
    if (!data || !version || !identity) throw new Error('malformed');
    for (let i = 0; i < part.length; i++) {
      const byte = part.charCodeAt(i);
      if (read.kind === 'text' && line < read.offset) {
        if (byte === 10) line++;
        continue;
      }
      if (written >= data.length) throw new Error('too_large');
      data[written++] = byte;
      if (read.kind === 'text' && byte === 10 && ++line === read.offset + read.limit) {
        advance({ line, offset: offset + i + 1, version, identity });
        return { data: data.slice(0, written - 1), version, bytes, offset: read.offset, lines: read.limit, eof: offset + i + 1 === bytes };
      }
    }
    offset += part.length;
  } while (offset < bytes && (read.kind === 'text' || written < data.length));
  if (read.kind !== 'text') return { data, version, bytes, offset: start, eof: offset >= bytes };
  const terminated = written > 0 && data[written - 1] === 10;
  const length = written - Number(terminated);
  if (length > FILE_PREVIEW_LIMITS.pageBytes) throw new Error('too_large');
  const lines = written ? line - read.offset + Number(!terminated) : 0;
  return { data: data.slice(0, length), version, bytes, offset: read.offset, lines, eof: true };
}
