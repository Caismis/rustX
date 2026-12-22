import { statSync } from 'node:fs';
import { LocalWorkspaceHost, type LocalHostConfig } from '../host/workspaces.ts';
import type { SourceSettings } from '../../protocol/app-server/v103.ts';
import type { ClientWorkspace } from '../host/workspace-picker.ts';
import { WorkspaceHostError } from '../shared/workspaces/host.ts';

type RegistryRow = { id: string; cwd: string; displayName: string };
type HostAdapters = ConstructorParameters<typeof LocalWorkspaceHost>;

export class FixtureWorkspaceHost extends LocalWorkspaceHost {
  constructor(config: LocalHostConfig & { registrations: RegistryRow[]; readSettings?: (row: ClientWorkspace) => SourceSettings },
    desktop?: HostAdapters[1], readSession?: HostAdapters[2], observeTerminals?: HostAdapters[3]) {
    const { registrations, readSettings, ...host } = config;
    const available = registrations.map(({ id, cwd, displayName }) => {
      const { dev, ino } = statSync(cwd, { bigint: true });
      return { id, path: cwd, display_name: displayName, template_eligible: true, identity: { device: String(dev), inode: String(ino) } };
    });
    const registry = new Map(available.map(row => [row.id, row]));
    async function exchange<T>(_endpoint: string, _token: string, request: { operation: string } & Record<string, unknown>, signal: AbortSignal): Promise<T> {
      signal.throwIfAborted();
      if (request.operation === 'list-workspaces') return [...registry.values()] as T;
      if (request.operation === 'remove') {
        if (!registry.delete(String(request.workspace_id))) throw new WorkspaceHostError('Unknown workspace', 'workspace_unavailable');
        return null as T;
      }
      if (request.operation === 'register') {
        const path = String(request.path);
        const row = available.find(workspace => workspace.path === path);
        if (row) { registry.set(row.id, row); return row as T; }
      }
      if (request.operation === 'read-settings' && readSettings) {
        const row = registry.get(String(request.workspace_id));
        if (row) return readSettings(row) as T;
      }
      throw new Error(`Unexpected fixture workspace request: ${request.operation}`);
    }
    super({ ...host, productHostToken: host.productHostToken ?? 'fixture-product-host' }, desktop, readSession, observeTerminals, exchange);
  }
}
