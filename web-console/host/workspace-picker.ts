import { WorkspaceHostError } from '../src/workspaces/host.ts';

export interface ClientBrowseInfo {
  environment_id: string;
  home: string;
  cwd: string;
  roots: string[];
  capabilities: string[];
}

export interface ClientDirectory {
  path: string;
  home: string;
  breadcrumbs: string[];
  entries: { name: string; hidden: boolean; symlink: boolean }[];
  truncated: boolean;
}

export interface ClientWorkspace {
  id: string;
  path: string;
  display_name: string;
}

/** An authenticated workspace operation on the App Server. */
export function workspaceRequest<T>(endpoint: string, credential: string, request: { operation: string }, signal: AbortSignal): Promise<T> {
  signal.throwIfAborted();
  const url = new URL(endpoint);
  if (url.pathname !== '/' || url.search || url.hash || url.username || url.password) throw new Error('Invalid Product Host native endpoint');
  url.pathname = '/product-host/workspace-picker';
  const socket = new WebSocket(url, ['rustx.product-host.workspace-picker.v1', `rustx-product-host.${credential}`]);
  const mutation = ['create-directory', 'register', 'remove', 'write-settings'].includes(request.operation);
  return new Promise((resolve, reject) => {
    let dispatched = false;
    const finish = () => { signal.removeEventListener('abort', abort); socket.close(); };
    const abort = () => {
      finish();
      reject(mutation && dispatched
        ? new WorkspaceHostError('Workspace operation outcome is unconfirmed.', 'unavailable', true)
        : signal.reason);
    };
    signal.addEventListener('abort', abort, { once: true });
    socket.addEventListener('open', () => {
      if (signal.aborted) return abort();
      try { socket.send(JSON.stringify(request)); dispatched = true; }
      catch (error) { finish(); reject(error); }
    }, { once: true });
    socket.addEventListener('message', event => {
      try {
        if (signal.aborted) return abort();
        if (typeof event.data !== 'string' || Buffer.byteLength(event.data) > 1_048_576) throw new Error('Invalid workspace response');
        const response = JSON.parse(event.data);
        if (typeof response?.Err?.code === 'string' && typeof response.Err.message === 'string') {
          throw new WorkspaceHostError(response.Err.message, response.Err.code, response.Err.code === 'committed_durability_uncertain');
        }
        if (!response || !Object.hasOwn(response, 'Ok')) throw new Error('Invalid workspace response');
        resolve(response.Ok as T);
      } catch (error) {
        reject(error instanceof WorkspaceHostError || !mutation || !dispatched ? error
          : new WorkspaceHostError('Workspace operation outcome is unconfirmed.', 'unavailable', true));
      }
      finally { finish(); }
    }, { once: true });
    const unavailable = () => {
      finish();
      reject(new WorkspaceHostError('The execution environment is unavailable.', 'unavailable', mutation && dispatched));
    };
    socket.addEventListener('error', unavailable, { once: true });
    socket.addEventListener('close', unavailable, { once: true });
  });
}
