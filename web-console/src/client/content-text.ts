import type { ContentRef } from '../../../protocol/app-server/v108';
import type { ContentCache } from '../../../protocol/app-server/content-cache';
import type { ByteReader } from '../../../protocol/app-server/stream-original';

export const TEXT_PAGE = 65536;
/** Structured renderers need complete documents. Larger originals use the byte viewer. */
export const STRUCTURED_BYTES = 2 * TEXT_PAGE;
export class PagedOriginal extends Error {
  constructor(readonly read: ByteReader, readonly end: number, readonly binary = false, readonly pageOwner: object = {}) {
    super('Original content requires paged viewing.');
  }
}

export async function textPage(source: PagedOriginal, start: number, current: () => boolean, size = TEXT_PAGE, resumeAt?:number) {
  // Reconstruct only the unfinished UTF-8 scalar at a random access boundary.
  let offset = resumeAt ?? (start && !source.binary ? start - 3 : start);
  const end = Math.min(start + size, source.end);
  const bytes = new Uint8Array(end - offset);
  const base = offset;
  do {
    if (!current()) throw Error('Content view was replaced.');
    const chunk = await source.read(offset, current);
    if (!current() || (chunk.next ?? source.end) !== offset + chunk.bytes.length) throw Error('Content extent changed.');
    bytes.set(chunk.bytes.subarray(0, end - offset), offset - base);
    offset += chunk.bytes.length;
  } while (offset < end);
  if (source.binary) return btoa(Array.from(bytes, byte => String.fromCharCode(byte)).join(''));
  let from = Math.max(0, start - base);
  if (from && (bytes[from] & 192) === 128) {
    do { from--; } while (from && (bytes[from] & 192) === 128);
  }
  return new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes.subarray(from), { stream: end < source.end });
}

export async function readContentText(cache: ContentCache, reference: ContentRef, current: () => boolean) {
  const source = new PagedOriginal((offset, owns) => cache.read(reference, offset, owns), reference.readable_end, reference.representation === 'binary_bytes');
  if (source.end > STRUCTURED_BYTES) throw source;
  return textPage(source, 0, current, STRUCTURED_BYTES);
}
