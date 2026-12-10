import type { RuntimeClientProjectionHeadView } from '../../../../protocol/app-server/v88';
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
  const scope = tx(head.original_items === 1 ? 'agent:context.compacted-scope.one' : 'agent:context.compacted-scope.other',
    { original: head.original_items, derived: head.derived_items });
  return <div data-compaction-checkpoint={head.checkpoint_id}>
    <CompactionMessage committed title={title ?? tx('agent:context.succeeded')} summary={head.summary_preview ? scope : tx('agent:context.summary-unavailable')}>
      {head.summary_preview && <div>
        <MarkdownText text={head.summary_preview.text}/>
        {head.summary_preview.truncated && <p>{tx('agent:context.summary-truncated')}</p>}
      </div>}
    </CompactionMessage>
  </div>;
}
