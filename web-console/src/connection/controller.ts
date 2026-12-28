import { RecoveryBackoff } from '../client/recovery';
import { message, type DisplayText } from '../locale/translation';
import type { AppServerClient } from '../client/app-server';
import { carrierFetch } from '../carrier/http';

export type ConnectionMode = 'local' | 'remote';
export interface ConnectionSelection { mode: ConnectionMode; selectedMode: ConnectionMode; busy: boolean; error?: DisplayText }
/** Selects the source of admission material; the native client owns socket/protocol state. */
export class ConnectionController {
  private state: ConnectionSelection = { mode: 'local', selectedMode: 'local', busy: false };
  private listeners = new Set<() => void>();
  private epoch = 0;
  private readonly recovery = new RecoveryBackoff();
  private remote?: { endpoint: string; token: string };
  constructor(private client: AppServerClient, private fetchBootstrap: (path: string, init?: RequestInit) => Promise<Response> = carrierFetch) {}
  subscribe = (listener: () => void) => { this.listeners.add(listener); return () => { this.listeners.delete(listener); }; };
  getSnapshot = () => this.state;
  private publish(patch: Partial<ConnectionSelection>) { this.state = { ...this.state, ...patch }; this.listeners.forEach(listener => listener()); }
  private begin() {
    this.recovery.reset();
    return ++this.epoch;
  }
  private retry(epoch: number) {
    if (epoch !== this.epoch) return;
    const generation = this.client.getSnapshot().generation;
    this.recovery.schedule(() => {
      if (epoch === this.epoch && generation === this.client.getSnapshot().generation) void this.resume(epoch);
    });
  }
  async select(mode: ConnectionMode) {
    const epoch = this.begin();
    this.publish({ selectedMode: mode, busy: true, error: undefined });
    if (mode === 'local') await this.local(epoch);
    else if (this.remote) await this.connect(this.remote.endpoint, this.remote.token, epoch, 'remote');
    else this.publish({ busy: false });
  }

  start = () => this.reconnect();
  reconnect() { return this.resume(this.begin()); }
  private async resume(epoch: number) {
    this.publish({ busy: true, error: undefined });
    if (this.state.mode === 'local') await this.local(epoch);
    else if (this.remote) await this.connect(this.remote.endpoint, this.remote.token, epoch, 'remote');
    else this.publish({ busy: false, error: message('settings:connection.remote-required') });
  }
  async connectRemote(endpoint: string, token: string) {
    const epoch = this.begin();
    this.publish({ busy: true, error: undefined });
    await this.connect(endpoint, token, epoch, 'remote');
  }
  async disconnect() {
    const epoch = this.begin(); this.publish({ busy: false, error: undefined });
    try { await this.client.disconnect(); }
    catch { if (epoch === this.epoch) this.publish({ error: message('settings:connection.previous-open') }); }
  }
  private async local(epoch: number) {
    const generation = this.client.getSnapshot().generation;
    try {
      const response = await this.fetchBootstrap('/__rustx/bootstrap', { credentials: 'same-origin', cache: 'no-store', redirect: 'error' });
      if (response.status === 401 || response.status === 403) {
        if (epoch === this.epoch) this.publish({ busy: false, error: message('settings:connection.auth-required') });
        return;
      }
      if (this.recovery.active && response.status >= 500) this.retry(epoch);
      if (!response.ok || !response.headers.get('content-type')?.includes('application/json')) throw new Error('No local managed connection is available. Reopen the launcher URL or configure a Remote App Server in Settings.');
      const material: unknown = await response.json();
      if (!material || typeof material !== 'object' || !('connectionMode' in material) || material.connectionMode !== 'local'
        || !('appServerEndpoint' in material) || typeof material.appServerEndpoint !== 'string'
        || !('appServerTransportToken' in material) || typeof material.appServerTransportToken !== 'string') throw new Error('Invalid local bootstrap response.');
      if (epoch === this.epoch && generation === this.client.getSnapshot().generation) await this.connect(material.appServerEndpoint, material.appServerTransportToken, epoch, 'local', `${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/`);
    } catch (error) {
      if (epoch !== this.epoch) return;
      if (this.recovery.active && error instanceof TypeError) this.retry(epoch);
      this.publish({ busy: false, error: message('settings:connection.local-unavailable') });
    }
  }
  private async connect(endpoint: string, token: string, epoch: number, mode: ConnectionMode, dial?: string) {
    try {
      await this.client.connect(endpoint, token, this.client.isSameAuthority(endpoint) ? 'reconnect' : 'replace-authority', () => {
        if (mode === 'remote') this.remote = { endpoint, token };
        if (epoch === this.epoch) this.publish({ mode, selectedMode: mode });
      }, dial, () => {
        if (this.recovery.active || this.client.getSnapshot().connection === 'stale') this.retry(epoch);
      });
      if (epoch === this.epoch && this.client.getSnapshot().connection === 'connected') this.recovery.reset();
    }
    catch (error) { if (epoch === this.epoch) this.publish({ error: error instanceof Error ? error.message : message('settings:connection.failed') }); }
    finally { if (epoch === this.epoch) this.publish({ busy: false }); }
  }
}
