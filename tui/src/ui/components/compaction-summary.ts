/**
 * Pi Coding Agent compaction-message presentation, adapted to native checkpoints.
 * Reference: earendil-works/pi@850ea2eae2f39eb16ae14e1f09448eab6da2188a,
 * packages/coding-agent/src/modes/interactive/components/compaction-summary-message.ts.
 * Copyright (c) 2025 Mario Zechner. MIT; see THIRD_PARTY_NOTICES.md.
 */
import { Box, Text } from '@earendil-works/pi-tui';
import type { RuntimeClientCompactionView, RuntimeClientProjectionHeadView } from '../../protocol/app-server.ts';
import { messageMarkdown } from './message-markdown.ts';
import { groupedQuantity } from '../../protocol/quantities.ts';
import { sanitizeField } from '../../sanitize.ts';
import { background, role } from '../theme.ts';

/** Expansion is a view preference; only a committed native head supplies content. */
export class CompactionSummary extends Box {
  constructor(head: RuntimeClientProjectionHeadView, expanded: boolean, receipt?: RuntimeClientCompactionView) {
    super(1, 0, background.compaction);
    if (!expanded) {
      this.addChild(new Text(role.compactionText('Compaction complete'), 0, 0));
      return;
    }
    const before = receipt?.checkpoint_id === head.checkpoint_id ? receipt.tokens_before : undefined;
    const label = before ? `Compacted from ${before.source === 'estimated' ? '~' : ''}${groupedQuantity(before.input_tokens)} tokens` : 'Context compacted';
    const preview = head.summary_preview;
    if (!preview) {
      this.addChild(new Text(role.compactionText(`${label} · Summary unavailable`), 0, 0));
    } else {
      this.addChild(messageMarkdown(`**${label}**\n\n${sanitizeField(preview.text, true)}`, 0, "final"));
      if (preview.truncated) this.addChild(new Text(role.meta('Summary preview'), 0, 0));
    }
  }
}
