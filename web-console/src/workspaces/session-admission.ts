import type { AppServerClient } from '../client/app-server';
import type { OperationAdmission } from '../client/contracts';
import { sameEndpoint } from '../../shared/workspaces/endpoint';
import { WorkspaceAuthority } from './authority';

/** Keep an operation attached to its current App Server and Product Host. */
export class WorkspaceSessionAdmission {
  constructor(private readonly authority: WorkspaceAuthority, private readonly client: AppServerClient) {}

  admit = async (_id: string, current: () => boolean): Promise<false | OperationAdmission> => {
    const { generation, endpoint } = this.client.getSnapshot();
    const observation = await this.authority.observe();
    const admitted = () => current() && observation.current()
      && generation === this.client.getSnapshot().generation && endpoint === this.client.getSnapshot().endpoint;
    if (!admitted()) return false;
    if (!endpoint || !sameEndpoint(observation.catalog.endpoint, endpoint)) throw new Error('No matching rustX endpoint.');
    return { current: admitted, validate: async signal => {
      if (!admitted() || signal.aborted) return false;
      const retired = new AbortController();
      const release = this.authority.subscribe(() => retired.abort());
      try {
        await this.authority.observe(AbortSignal.any([signal, retired.signal]));
        return admitted();
      } catch (cause) {
        if (!admitted()) return false;
        throw cause;
      } finally { release(); }
    } };
  };
}
