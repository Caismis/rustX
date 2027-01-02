import { ContentCache } from './content-cache.ts';
import { contentSourceKey } from './content-identity.ts';
import type { ContentRef } from './v110.ts';

type Demand = {
  ref: ContentRef;
  current: () => boolean;
  publish: (ref: ContentRef, text: string) => void;
  failed: (error: unknown) => void;
};

export function isLiveText(ref: ContentRef): boolean {
  return ref.source.type === 'live_publication_prefix' && ref.source.component === 'payload' && ref.representation === 'utf8_text';
}

export function extendsLiveText(before: ContentRef, after: ContentRef): boolean {
  return isLiveText(before) && contentSourceKey(before) === contentSourceKey(after)
    && after.content_revision >= before.content_revision && after.readable_end >= before.readable_end;
}

export class LiveText {
  private demand?: Demand;
  private prefix = { text: '', end: 0 };
  private reading = false;
  private readonly cache: ContentCache;
  private readonly limit: number;

  constructor(read: ConstructorParameters<typeof ContentCache>[0], limit = Infinity) {
    this.limit = limit;
    this.cache = new ContentCache(read, 0);
  }

  follow(demand: Demand): string {
    if (this.demand && !extendsLiveText(this.demand.ref, demand.ref)) this.clear();
    this.demand = demand;
    if (!this.reading && this.prefix.end < Math.min(this.limit, demand.ref.readable_end)) void this.advance();
    return this.prefix.text;
  }

  clear() {
    this.demand = undefined;
    this.prefix = { text: '', end: 0 };
  }

  private async advance() {
    this.reading = true;
    try {
      while (this.demand?.current() && this.prefix.end < Math.min(this.limit, this.demand.ref.readable_end)) {
        const { ref } = this.demand;
        const end = Math.min(this.limit, ref.readable_end);
        const prefix = this.prefix;
        const current = () => prefix === this.prefix && !!this.demand?.current() && extendsLiveText(ref, this.demand.ref);
        const decoder = new TextDecoder('utf-8', {fatal: true, ignoreBOM: true});
        let offset = prefix.end;
        let suffix = '';
        try {
          do {
            const { bytes } = await this.cache.read(ref, offset, current);
            const part = bytes.subarray(0, end - offset);
            offset += part.length;
            suffix += decoder.decode(part, {stream: offset < ref.readable_end});
          } while (offset < end);
        } catch (error) {
          if (prefix !== this.prefix || this.demand?.ref !== ref) continue;
          if (current()) this.demand.failed(error);
          return;
        }
        if (!current()) continue;
        prefix.text += suffix;
        prefix.end = offset;
        this.demand.publish(ref, prefix.text);
      }
    } finally {
      this.reading = false;
    }
  }
}
