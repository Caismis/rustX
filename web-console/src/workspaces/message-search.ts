import type { MessageSearchHit } from '../../../protocol/app-server/v107';
import type { AppServerClient } from '../client/app-server';
import { RpcFailure } from '../client/errors';

type Page = { hits: MessageSearchHit[]; next_cursor?: string | null; indexing: boolean; status: 'loading' | 'ready' | 'failed' };
const empty: Page = { hits: [], indexing: false, next_cursor: null, status: 'ready' };

export class MessageSearch {
  private page = empty;
  private timer?: ReturnType<typeof setTimeout>;
  private sequence = 0;
  private controller?: AbortController;
  private listeners = new Set<() => void>();

  constructor(private client: Pick<AppServerClient, 'searchMessages' | 'getSnapshot'>) {}

  snapshot = () => this.page;
  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
      if (!this.listeners.size) this.cancel();
    };
  };

  private publish(page: Page) {
    this.page = page;
    for (const listener of this.listeners) listener();
  }

  private cancel() {
    clearTimeout(this.timer);
    this.controller?.abort();
    this.sequence++;
  }

  search(query: string, include_tools: boolean, append = false) {
    this.cancel();
    query = query.trim();
    if (!query) return this.publish(empty);
    const sequence = this.sequence;
    const generation = this.client.getSnapshot().generation;
    const current = () => sequence === this.sequence && generation === this.client.getSnapshot().generation;
    const previous = append ? this.page : empty;
    const cursor = previous.next_cursor;
    this.publish({ ...previous, status: 'loading' });
    const load = async () => {
      if (!current()) return;
      try {
        this.controller = new AbortController();
        const result = await this.client.searchMessages({ query, include_tools, cursor }, this.controller.signal);
        if (current()) this.publish({ ...result, hits: [...previous.hits, ...result.hits], status: 'ready' });
      } catch (cause) {
        if (!current()) return;
        if (cursor && cause instanceof RpcFailure && cause.error.message.includes('stale search cursor')) {
          this.search(query, include_tools);
        } else this.publish({ ...previous, status: 'failed' });
      }
    };
    if (append) void load();
    else this.timer = setTimeout(load, 150);
  }
}
