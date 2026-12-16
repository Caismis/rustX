import type { WorkflowLibrary } from '../../../../../protocol/app-server/v96';
import { presentationWarning } from '../document/diagnostics';
import { classifyFailure, scopeKey, type WorkflowFailure, type WorkflowScopePort } from '../port';
import type { LibraryObservation } from './library';

type Intent = { enabled: boolean; revision: string };
export interface MembershipState {
  desired: ReadonlyMap<string, Intent>;
  failures: ReadonlyMap<string, WorkflowFailure>;
  readFailure?: WorkflowFailure;
}

interface Queue {
  listing: WorkflowLibrary;
  desired: Map<string, Intent>;
  failures: Map<string, WorkflowFailure>;
  running: boolean;
  readFailure?: WorkflowFailure;
}

const keyOf = (port: WorkflowScopePort) => JSON.stringify([port.endpoint, port.authority, scopeKey(port.scope)]);
type Listener = (key: string, listing: WorkflowLibrary, state: MembershipState) => void;

/** Both the Global tab and inherited section can author the same rustx.toml.
 * A queue belongs to that authority and scope, independent of either view. */
export class WorkflowMembership {
  private readonly queues = new Map<string, Queue>();
  private readonly listeners = new Set<Listener>();
  private readonly versions = new Map<string, number>();

  subscribe(listener: Listener) {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  }

  matches(port: WorkflowScopePort, key: string) {
    return keyOf(port) === key;
  }

  state(port: WorkflowScopePort): MembershipState | undefined {
    const queue = this.queues.get(keyOf(port));
    if (queue) return { desired: new Map(queue.desired), failures: new Map(queue.failures), readFailure: queue.readFailure };
  }

  version(port: WorkflowScopePort) {
    return this.versions.get(keyOf(port));
  }

  async list(port: WorkflowScopePort, refresh: boolean) {
    const key = keyOf(port);
    const current = this.queues.get(key);
    const version = this.version(port);
    if (current?.running && !refresh) return { port, listing: current.listing, version };
    const listing = await port.list();
    return { port, listing, version };
  }

  accept({ port, listing }: LibraryObservation) {
    const key = keyOf(port);
    const current = this.queues.get(key);
    if (!current) return;
    if (current.listing.directory !== listing.directory) {
      if (!current.running) this.queues.delete(key);
      return;
    }
    current.listing = listing;
    if (current.readFailure) {
      current.readFailure = undefined;
      void this.drain(port, current);
    }
    return this.state(port);
  }

  set({ port, listing }: LibraryObservation, id: string, enabled: boolean) {
    const key = keyOf(port);
    const queue: Queue = this.queues.get(key) ?? { listing, desired: new Map(), failures: new Map(), running: false };
    if (!queue.running) queue.listing = listing;
    const file = queue.listing.files.find(file => file.id === id);
    if (!file || queue.readFailure || listing.directory !== queue.listing.directory) return;
    this.queues.set(key, queue);
    queue.failures.delete(id);
    queue.desired.set(id, { enabled, revision: file.revision });
    this.publish(port, queue);
    if (!queue.running) void this.drain(port, queue);
  }

  private publish(port: WorkflowScopePort, queue: Queue) {
    const key = keyOf(port);
    this.versions.set(key, (this.versions.get(key) ?? 0) + 1);
    const state = this.state(port)!;
    for (const listener of this.listeners) listener(key, queue.listing, state);
  }

  private async drain(port: WorkflowScopePort, queue: Queue) {
    queue.running = true;
    while (queue.desired.size) {
      const [id, intent] = queue.desired.entries().next().value!;
      const { listing } = queue;
      const file = listing.files.find(file => file.id === id);
      const revision = listing.configuration_revision;
      if (!revision || !file || file.revision !== intent.revision || (file.diagnostic && !presentationWarning(file.diagnostic))) {
        queue.failures.set(id, { kind: 'unavailable', message: 'workflow_changed' });
        queue.desired.delete(id);
      } else if (file.enabled === intent.enabled) {
        queue.desired.delete(id);
      } else {
        try {
          const saved = await port.enable(id, revision, intent.enabled, listing.target);
          if (queue.listing.configuration_revision === revision || queue.listing.configuration_revision === saved) {
            queue.listing = { ...queue.listing, configuration_revision: saved,
              files: queue.listing.files.map(row => row.id === id ? { ...row, enabled: intent.enabled } : row) };
            if (queue.desired.get(id)?.enabled === intent.enabled) queue.desired.delete(id);
            this.publish(port, queue);
            continue;
          }
          // An intervening refresh and this receipt have incomparable content hashes.
          if (queue.desired.get(id) === intent) queue.desired.delete(id);
        } catch (error) {
          if (queue.desired.get(id) === intent) {
            queue.desired.delete(id);
            queue.failures.set(id, classifyFailure(error, true));
          }
        }
        this.publish(port, queue);
        try {
          const observed = await port.list();
          if (observed.directory !== listing.directory) throw new Error('Workspace changed');
          queue.listing = observed;
        } catch (cause) {
          queue.readFailure = classifyFailure(cause, false);
          break;
        }
      }
      this.publish(port, queue);
    }
    queue.running = false;
    if (queue.readFailure) this.publish(port, queue);
    else if (!queue.failures.size) this.queues.delete(keyOf(port));
  }
}
