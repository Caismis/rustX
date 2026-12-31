import { domainOriginalValue, domainValue } from '../../../protocol/app-server/domain-observation';
import type { AppServerClient } from './app-server';
import { isReadCutExpiredError } from './trace-errors';
import type { RuntimeClientJob } from '../../../protocol/app-server/v108';

type State = RuntimeClientJob['state'];
const order: Partial<Record<State, number>> = { starting: 0, running: 1, cancelling: 2, publishing_terminal: 3 };

export function regressesJob(previous: State, next: State): boolean {
  return (order[previous] ?? 4) > (order[next] ?? 4);
}

/** Keep page membership and ordering. Compare only the same native execution. */
export function retainJobProgress(rows: RuntimeClientJob[], known: readonly RuntimeClientJob[]): RuntimeClientJob[] {
  if (!known.length || !rows.length || rows === known) return rows;
  const byId = new Map(known.map(job => [job.job_id, job]));
  let result = rows;
  rows.forEach((row, index) => {
    const prior = byId.get(row.job_id);
    if (prior?.handle === row.handle && regressesJob(prior.state, row.state)) {
      if (result === rows) result = rows.slice();
      result[index] = prior;
    }
  });
  return result;
}

export async function readJobPage<T>(current: () => boolean, read: (restart: boolean) => Promise<T>): Promise<T> {
  for (let attempt = 0; ; attempt++) {
    try { return await read(attempt > 0); }
    catch (error) {
      if (attempt >= 2 || !current() || !isReadCutExpiredError(error)) throw error;
    }
  }
}

export function readJob(client: AppServerClient, session: string, row: RuntimeClientJob, current: () => boolean, signal: AbortSignal) {
  const target = client.target(session);
  return readJobPage(current, async () => {
    const { page } = await client.request({ method: 'job/status', params: { target, job_id: row.job_id } }, 'domain_page', undefined, current, signal);
    if (page.domain !== `jobs.${row.job_id}` || page.read_cut.conversation_id !== target.conversation_id) throw Error('Job details source changed.');
    const reader = client.reads.domainReader(target, current);
    const header = await domainValue<RuntimeClientJob>(page, reader);
    const original = header.deferred_fields?.length ? await domainOriginalValue<RuntimeClientJob>(page, reader) : header;
    if (original.job_id !== row.job_id || original.handle !== row.handle) throw Error('Job identity changed.');
    client.observeJobRows(session, [original], current);
    return original;
  });
}
