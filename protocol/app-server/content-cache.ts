import type { ContentChunk, ContentRef } from './v110.ts';
import { contentRefKey, sameContentRef } from './content-identity.ts';

type RangeOwner = { cache: WeakRef<ContentCache>; key: string };

/** Finite loaded byte ranges, independent of Applied Cursor and source lifetime. */
export class ContentCache {
  private static readonly retained = new Set<RangeOwner>();
  private static readonly waiting: (() => void)[] = [];
  private static fetching = 0;
  private bytes = 0;
  private active = 0;
  private readonly ranges = new Map<string, { bytes: Uint8Array; owner: RangeOwner }>();
  private fetch: (ref: ContentRef, offset: number, maxBytes: number, current: () => boolean) => Promise<ContentChunk>;
  private byteLimit: number;
  constructor(fetch: (ref: ContentRef, offset: number, maxBytes: number, current: () => boolean) => Promise<ContentChunk>, byteLimit = 4 * 1024 * 1024) { this.fetch = fetch; this.byteLimit = byteLimit; }
  private forget(key: string) {
    const entry = this.ranges.get(key);
    if (!entry) return;
    this.ranges.delete(key);
    this.bytes -= entry.bytes.length;
    ContentCache.retained.delete(entry.owner);
  }

  private retain(key: string, bytes: Uint8Array) {
    this.forget(key);
    if (!this.byteLimit || bytes.length > this.byteLimit) return;
    const owner = { cache: new WeakRef(this), key };
    this.ranges.set(key, { bytes, owner });
    this.bytes += bytes.length;
    while (this.bytes > this.byteLimit) this.forget(this.ranges.keys().next().value!);
    const retained = ContentCache.retained;
    retained.add(owner);
    if (retained.size > 64) {
      const oldest = retained.values().next().value!;
      retained.delete(oldest);
      oldest.cache.deref()?.forget(oldest.key);
    }
  }

  async read(ref: ContentRef, offset: number, current: () => boolean): Promise<{ bytes: Uint8Array; next?: number }> {
    if (!Number.isSafeInteger(ref.readable_end) || ref.readable_end < 0
      || !Number.isSafeInteger(offset) || offset < 0 || offset > ref.readable_end) throw new Error('Invalid content range.');
    if (!current()) throw new Error('Content view was replaced.');
    const key = `${contentRefKey(ref)}:${offset}`, cached = this.ranges.get(key)?.bytes;
    if (cached) {
      this.retain(key, cached);
      const end = offset + cached.byteLength;
      return { bytes: cached.slice(), next: end < ref.readable_end ? end : undefined };
    }
    if (this.active >= 2) throw new Error('Content read capacity reached.');
    if (ContentCache.waiting.length >= 32) throw new Error('Content read capacity reached.');
    this.active++;
    if (ContentCache.fetching < 4) ContentCache.fetching++;
    else await new Promise<void>(resolve => ContentCache.waiting.push(resolve));
    try {
      if (!current()) throw new Error('Content view was replaced.');
      const chunk = await this.fetch(ref, offset, 65_536, current);
      if (!current()) throw new Error('Content view was replaced.');
      if(chunk.data_base64.length>87_384 || chunk.data_base64.length%4!==0 || chunk.data_base64.length/4*3-(chunk.data_base64.endsWith('==')?2:chunk.data_base64.endsWith('=')?1:0)>65_536)throw new Error('Encoded native range exceeds the decoded-byte bound.');
      const bytes = Uint8Array.from(atob(chunk.data_base64), value => value.charCodeAt(0));
      if (!sameContentRef(chunk.content_ref, ref) || chunk.offset !== offset || chunk.readable_end !== ref.readable_end || bytes.length > 65_536
        || chunk.end_offset !== offset + bytes.length || chunk.end_offset > ref.readable_end || offset < ref.readable_end && bytes.length === 0
        || chunk.complete !== (chunk.end_offset === ref.readable_end) || (chunk.next_offset ?? undefined) !== (chunk.complete ? undefined : chunk.end_offset)) throw new Error('Invalid authoritative content chunk.');
      this.retain(key, bytes);
      return { bytes: bytes.slice(), next: chunk.next_offset ?? undefined };
    } finally {
      this.active--;
      const next = ContentCache.waiting.shift();
      if (next) next();
      else ContentCache.fetching--;
    }
  }

  clear() {
    for (const key of this.ranges.keys()) this.forget(key);
  }
}
