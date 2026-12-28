import { useClientSelector } from '../../client/selectors';
import { readFreshCut } from '../../client/trace-content';
import { regressesJob } from '../../client/job-observation';
import { useState } from 'react';
import type { AppServerClient } from '../../client/app-server';
import { useTranslation } from '../../locale/react';
import { displayText } from '../../locale/translation';
import { jobDetails, jobResultItems, type JobResultItem } from '../../bindings/jobs';
import { Button } from '@/components/ui/button';
import { ToolDetails } from '../../presentation/agent/ToolDetails';
import { useActivityRequest } from '../components/useActivityRequest';
import { observationSourceIdentity, useObservationSource } from './ObservationSource';

/** The receipt stays historical. Resolve the selected Job through its supervisor. */
export function LinkedJob({ jobId }: { jobId: string }) {
  const source = useObservationSource();
  if (!source || !('target' in source) || !source.owned()) return null;
  return <JobControls key={JSON.stringify([observationSourceIdentity(source), jobId])} client={source.client} sessionId={source.target.session_id} jobId={jobId}/>;
}

function JobControls({ client, sessionId, jobId }: { client: AppServerClient; sessionId: string; jobId: string }) {
  const tx = useTranslation(), request = useActivityRequest({ client, sessionId });
  const [armed, setArmed] = useState(false);
  const [detail, setDetail] = useState<{ row: JobResultItem; caption?: string; current: () => boolean }>();
  const observation = useClientSelector(client, state => state.views[sessionId]?.jobPreview?.find(job => job.handle === jobId));
  const shown = detail?.current() ? detail : undefined;
  const row = shown && observation && regressesJob(observation.state, shown.row.state)
    ? { ...shown.row, state: observation.state, exitCode: observation.result?.exit_code ?? undefined } : shown?.row;
  function inspect(stop: boolean) {
    setArmed(false);
    void request.run(async (client, target, current) => {
      const params = { target, job_id: jobId };
      const { result } = stop ? await client.request({ method: 'job/kill', params }, 'job_kill', undefined, current)
        : await readFreshCut(current, () => client.request({ method: 'job/output', params: { ...params, wait: false } }, 'job_output', undefined, current));
      const row = jobResultItems(result)?.[0];
      if (!row || row.jobId !== jobId) throw Error('Job identity changed.');
      if (observation) client.observeJobRows(sessionId, [{ ...observation, state: row.state }], current);
      if ((stop || row.outputError) && shown?.row.output && !row.output) row.output = shown.row.output;
      const caption = 'outcome' in result ? tx(result.outcome === 'stopped' ? 'tools:job.stopped' : 'tools:job.already-finished')
        : result.truncated && result.output ? tx('common:activity.job-output-truncated') : undefined;
      if (current()) setDetail(previous => previous?.current() && regressesJob(previous.row.state, row.state) ? previous : { row, caption, current });
    }, false);
  }
  return <div className="flex flex-col gap-1" aria-busy={request.pending}>
    <div className="flex flex-wrap gap-2">
      <Button variant="ghost" disabled={request.disabled} onClick={() => inspect(false)}>{tx(shown ? 'common:session-product.refresh-observation' : 'common:activity.job-details')}</Button>
      {row && (row.state === 'starting' || row.state === 'running') && <Button variant="ghost" disabled={request.disabled} onClick={() => armed ? inspect(true) : setArmed(true)}>
        {armed ? tx('common:activity.job-stop-action') : tx('common:activity.job-stop', { label: jobId })}
      </Button>}
    </div>
    {request.error && <p role="alert">{displayText(tx, request.error)}</p>}
    {row && <ToolDetails model={{ ...jobDetails([row], tx), caption: shown?.caption }}/>}
  </div>;
}
