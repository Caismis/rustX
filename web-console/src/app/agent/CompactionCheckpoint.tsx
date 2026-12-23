import type { RuntimeClientProjectionHeadView } from '../../../../protocol/app-server/v104';
import { useTranslation } from '../../locale/react';
import { CompactionMessage } from '../../presentation/agent/Message';
import { MarkdownText } from '../../presentation/markdown/MarkdownText';

/** A native checkpoint supplies summary content, never a second transcript.
 *
 * The summary comes from the compaction record itself: `session/projections`
 * recomputes each page record's bounded summary, so expansion performs no
 * additional read. */
export function CompactionCheckpoint({ head, title }: { head: RuntimeClientProjectionHeadView; title?: string }) {
  const tx = useTranslation();
  return <div data-compaction-checkpoint={head.checkpoint_id}>
    <CompactionMessage committed title={title ?? tx('agent:context.succeeded')} summary={tx(head.summary_preview ? 'agent:context.expand' : 'agent:context.summary-unavailable')}>
      {head.summary_preview && <div>
        <MarkdownText text={head.summary_preview.text}/>
        {head.summary_preview.truncated && <p>{tx('agent:context.summary-truncated')}</p>}
      </div>}
    </CompactionMessage>
  </div>;
}
