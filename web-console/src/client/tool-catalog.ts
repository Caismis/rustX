import type { SourceMutation, SourceScope, WorkflowToolSource } from '../../../protocol/app-server/v103';
import { readToolCatalog, type ToolCatalogPage } from '../../../protocol/app-server/tool-catalog';

export type CatalogReadState<T> = { status: 'idle' | 'loading' | 'failed' } | { status: 'ready'; value: T };
export const idleCatalog = { status: 'idle' } as const;
export interface CatalogRead<T> {
  subscribe: (listener: () => void) => () => void;
  getSnapshot: () => CatalogReadState<T>;
  load: (refresh?: boolean, signal?: AbortSignal) => Promise<void>;
}
export interface CatalogScope {
  subscribe: (listener: () => void) => () => void;
  getRevision: () => number;
  sources: CatalogRead<readonly WorkflowToolSource[]>;
  source: (id: string, owner: SourceScope) => CatalogRead<WorkflowToolSource>;
}

type Entry = {
  state: CatalogReadState<readonly WorkflowToolSource[]>;
  source?: string;
  request?: { controller: AbortController; owners: Set<AbortSignal>; persistent: boolean; settled: Promise<void>; finish: () => void };
  expiry?: ReturnType<typeof setTimeout>;
  bytes?: number;
};

/** Browser-connection cache shared by every authoring surface. Source listings
 * have independent owners and are started only by an explicit user action. */
export class ToolCatalogReads {
  private readonly entries = new Map<string, Entry>();
  private readonly listeners = new Set<() => void>();
  private revision = 0;
  private readonly subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };
  private publish() {
    this.revision++;
    for (const listener of this.listeners) listener();
  }

  scope(scope: string, toolCatalog: ToolCatalogPage, owns: () => boolean = () => true): CatalogScope {
    const read = <T>(project: (rows: readonly WorkflowToolSource[]) => T, source?: string, owner?: SourceScope): CatalogRead<T> => {
      const key = JSON.stringify([scope, source, owner]);
      let seen: CatalogReadState<readonly WorkflowToolSource[]> = idleCatalog;
      let snapshot: CatalogReadState<T> = idleCatalog;
      return {
        subscribe: this.subscribe,
        getSnapshot: () => {
          const current = (owns() && this.entries.get(key)?.state) || idleCatalog;
          if (current !== seen) {
            seen = current;
            snapshot = current.status === 'ready' ? { status: 'ready', value: project(current.value) } : current;
          }
          return snapshot;
        },
        load: async (refresh, signal) => {
          if (!owns() || signal?.aborted) return;
          const entry = this.entries.get(key);
          if (entry?.request) {
            this.join(key, entry, signal);
            return entry.request.settled;
          }
          if (refresh || entry?.state.status !== 'ready') return this.load(key, toolCatalog, owns, source, owner, refresh, signal);
        },
      };
    };
    return { subscribe: this.subscribe, getRevision: () => this.revision,
      sources: read(rows => rows), source: (id, owner) => read(rows => rows[0], id, owner) };
  }

  invalidate(source?: string) {
    let changed = false;
    for (const [key, entry] of this.entries) {
      if (source === undefined || entry.source === source || entry.source === undefined) {
        this.remove(key, entry);
        changed = true;
      }
    }
    if (changed) this.publish();
  }

  configurationCommitted(mutation: SourceMutation) {
    if (mutation.kind === 'mcp') this.invalidate(mutation.id);
    else if (mutation.kind === 'repair_config' || mutation.kind === 'plugin_directory' ||
      mutation.kind === 'config' && ['plugin_package', 'plugin_mcp_policy'].includes(mutation.mutation.unit)) this.invalidate();
    else if (mutation.kind === 'resource_transfer' && mutation.resource.family === 'mcp') this.invalidate();
  }

  private remove(key: string, entry: Entry) {
    this.entries.delete(key);
    entry.request?.controller.abort();
    entry.request?.finish();
    clearTimeout(entry.expiry);
  }

  private join(key: string, entry: Entry, signal?: AbortSignal) {
    const request = entry.request!;
    if (!signal) { request.persistent = true; return; }
    if (request.owners.has(signal)) return;
    request.owners.add(signal);
    const unregister = () => {
      request.owners.delete(signal);
      if (entry.request === request && !request.persistent && !request.owners.size) {
        this.remove(key, entry);
        this.publish();
      }
    };
    signal.addEventListener('abort', unregister, { once: true, signal: request.controller.signal });
  }

  private load(key: string, toolCatalog: ToolCatalogPage, owns: () => boolean, source?: string, owner?: SourceScope, refresh?: boolean, signal?: AbortSignal) {
    const previous = this.entries.get(key);
    if (previous) this.remove(key, previous);
    const controller = new AbortController();
    let finish!: () => void;
    const settled = new Promise<void>(resolve => { finish = resolve; });
    const entry: Entry = { source, state: { status: 'loading' }, request: { controller, owners: new Set(), persistent: false, settled, finish } };
    this.entries.set(key, entry);
    this.join(key, entry, signal);
    this.publish();
    const settle = (state: Entry['state']) => {
      if (this.entries.get(key) !== entry) return;
      entry.request = undefined;
      controller.abort();
      if (!owns()) this.remove(key, entry);
      else {
        entry.state = state;
        entry.bytes = state.status === 'ready' ? new TextEncoder().encode(JSON.stringify(state.value)).byteLength : 0;
        entry.expiry = setTimeout(() => {
          this.remove(key, entry);
          this.publish();
        }, 30 * 60_000);
        this.prune();
      }
      this.publish();
      finish();
    };
    void readToolCatalog({ toolCatalog }, source, owner, { owns, signal: controller.signal, refresh }).then(
      page => settle({ status: 'ready', value: page.sources }), () => settle({ status: 'failed' }),
    );
    return settled;
  }

  private prune() {
    const settled = [...this.entries].filter(([, entry]) => !entry.request);
    let bytes = settled.reduce((total, [, entry]) => total + (entry.bytes ?? 0), 0);
    for (const [index, [key, entry]] of settled.entries()) {
      if (settled.length - index <= 32 && bytes <= 16 * 1024 * 1024) break;
      this.remove(key, entry);
      bytes -= entry.bytes ?? 0;
    }
  }
}
