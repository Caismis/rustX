import { WorkspaceHostError, WorkspaceRegisteredElsewhere } from '../shared/workspaces/host.ts';

export interface ClientWorkspace {
  id: string;
  path: string;
  display_name: string;
  identity: { device: string; inode: string };
  removing?: true;
  template_eligible: boolean;
  operation_id?: string;
  source_workspace_id?: string;
  source_name?: string;
}

type Request = { operation: string } & Record<string, unknown>;
type Pending = {
  request: Request;
  dispatched: boolean;
  succeed: (value: unknown) => void;
  fail: (error?: unknown) => void;
};

class WorkspaceConnection {
  private readonly socket: WebSocket;
  private readonly pending = new Map<number, Pending>();
  private nextId = 0;
  closed = false;

  constructor(endpoint: string, credential: string, lifetime: AbortSignal) {
    const url = new URL(endpoint);
    if (url.pathname !== '/' || url.search || url.hash || url.username || url.password) throw new Error('Invalid Product Host native endpoint');
    url.pathname = '/product-host/workspace-picker';
    this.socket = new WebSocket(url, ['rustx.product-host.workspace-picker.v3', `rustx-product-host.${credential}`]);
    const close = () => {
      if (this.closed) return;
      this.closed = true;
      lifetime.removeEventListener('abort', close);
      for (const entry of this.pending.values()) entry.fail();
      this.socket.close();
    };
    lifetime.addEventListener('abort', close, { once: true });
    this.socket.addEventListener('close', close, { once: true });
    this.socket.addEventListener('error', close, { once: true });
    this.socket.addEventListener('open', () => {
      for (const [id, entry] of this.pending) this.send(id, entry);
    }, { once: true });
    this.socket.addEventListener('message', event => {
      try {
        if (typeof event.data !== 'string' || Buffer.byteLength(event.data) > 1_048_576) throw new Error('Invalid workspace response');
        const { id, result } = JSON.parse(event.data);
        if (!Number.isSafeInteger(id)) throw new Error('Invalid workspace response ID');
        const entry = this.pending.get(id);
        if (!entry) return;
        if (typeof result?.Err?.code === 'string' && typeof result.Err.message === 'string') {
          entry.fail(result.Err.code === 'registered-elsewhere' && typeof result.Err.registered_path === 'string'
            ? new WorkspaceRegisteredElsewhere(result.Err.registered_path)
            : new WorkspaceHostError(result.Err.message, result.Err.code));
        } else if (result && Object.hasOwn(result, 'Ok')) {
          entry.succeed(result.Ok);
        } else {
          throw new Error('Invalid workspace response');
        }
      } catch { close(); }
    });
  }

  private send(id: number, entry: Pending) {
    try {
      this.socket.send(JSON.stringify({ id, request: entry.request }));
      entry.dispatched = true;
    } catch (error) { entry.fail(error); }
  }

  call<T>(request: Request, signal: AbortSignal): Promise<T> {
    if (this.pending.size >= 32) return Promise.reject(new WorkspaceHostError('Workspace management is busy', 'busy'));
    const id = ++this.nextId;
    const mutation = ['create-directory', 'register', 'remove', 'create-managed-workspace', 'delete-managed-workspace', 'set-template-eligibility', 'commit-settings'].includes(request.operation);
    return new Promise((resolve, reject) => {
      const finish = () => {
        this.pending.delete(id);
        signal.removeEventListener('abort', abort);
      };
      const entry: Pending = {
        request, dispatched: false,
        succeed: value => { finish(); resolve(value as T); },
        fail: error => {
          finish();
          const kind = error instanceof WorkspaceHostError ? error.kind : 'unavailable';
          const uncertain = mutation && entry.dispatched && (kind === 'unavailable' || kind === 'committed_durability_uncertain');
          reject(uncertain || !error ? new WorkspaceHostError('The execution environment is unavailable.', kind, uncertain) : error);
        },
      };
      const abort = () => {
        if (entry.dispatched && !this.closed) {
          try { this.socket.send(JSON.stringify({ cancel: id })); } catch {  }
        }
        entry.fail(signal.reason);
      };
      this.pending.set(id, entry);
      signal.addEventListener('abort', abort, { once: true });
      if (this.socket.readyState === WebSocket.OPEN) this.send(id, entry);
    });
  }
}

const connections = new WeakMap<AbortSignal, WorkspaceConnection>();

/** Reuse the authenticated Host transport. Request cancellation keeps the socket alive. */
export function workspaceRequest<T>(endpoint: string, credential: string, request: Request, signal: AbortSignal, lifetime?: AbortSignal): Promise<T> {
  signal.throwIfAborted();
  lifetime?.throwIfAborted();
  if (!lifetime) {
    const owner = new AbortController();
    const socket = new WorkspaceConnection(endpoint, credential, owner.signal);
    return socket.call<T>(request, signal).finally(() => owner.abort());
  }
  let socket = connections.get(lifetime);
  if (!socket || socket.closed) {
    socket = new WorkspaceConnection(endpoint, credential, lifetime);
    connections.set(lifetime, socket);
  }
  return socket.call<T>(request, signal);
}
