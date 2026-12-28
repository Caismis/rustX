import type { RuntimeClientJob } from '../../../../protocol/app-server/v106';
import { snapshotState } from '../../bindings/jobs';
import { readFreshCut } from '../../client/trace-content';
import { jobActive } from './job-state';
import { useSyncExternalStore } from 'react';
import { useReadSnapshot } from '../useReadSnapshot';
import type { AppServerClient } from '../../client/app-server';

export interface LiveJobOutput {
  text: string;
  truncated: boolean;
  error?: string;
  settled?: RuntimeClientJob;
}

const POLL_MS = 1000;
const noopSubscribe = () => () => {};
const noProof = () => undefined;

/** Only an expanded, live job reads the conversation-owned live output tail. */
export function useLiveJobOutput(client: AppServerClient | undefined, session: string | undefined, row: RuntimeClientJob | undefined, polling = true): LiveJobOutput | undefined {
  const job = row?.handle;
  const proof = useSyncExternalStore(
    client?.subscribe ?? noopSubscribe,
    client && session ? () => client.getSnapshot().views[session]?.attachmentObservation : noProof,
  );
  const read = useReadSnapshot<{ job: string; output: LiveJobOutput }>((signal, publish, previous) => {
    if (!client || !session || !job || !row || !proof) return;
    let last = previous?.job === job ? previous.output : undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const current = () => !signal.aborted && client.isAttachmentObservationCurrent(session, proof);
    const sample = async () => {
      if (!current()) return;
      try {
        const { result } = await readFreshCut(current, () => client.request({ method: 'job/output', params: { target: proof.target, job_id: job, wait: false } }, 'job_output', undefined, current, signal));
        if (result.job.id !== job) throw Error('Job identity changed.');
        last = { text: result.full_output_error && !result.output ? last?.text ?? '' : result.output, truncated: result.truncated && !!result.output, error: result.full_output_error ?? undefined };
        const state = snapshotState(result.job.status);
        if (state && !jobActive({ ...row, state })) last.settled = { ...row, state };
      } catch (cause) {
        last = { text: last?.text ?? '', truncated: last?.truncated ?? false, error: cause instanceof Error ? cause.message : String(cause) };
      }
      if (!current()) return;
      publish({ job, output: last });
      if (last.settled) client.observeJobRows(session, [last.settled], current);
      else if (current()) timer = setTimeout(() => { void sample(); }, POLL_MS);
    };
    void sample();
    signal.addEventListener('abort', () => clearTimeout(timer), { once: true });
  }, [client, session, proof, row?.job_id], polling && !!job, job);
  return read && read.job === job ? read.output : undefined;
}
