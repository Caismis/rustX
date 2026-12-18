import type { AnswerSpecification } from './v100.ts';

// Matches the native inline text and custom answer limits in events/interaction.rs.
// Count Unicode scalars, independent of UTF-8 bytes and UTF-16 code units.
export function exceededAnswerLimit(shape: AnswerSpecification, draft: string): number | undefined {
  const maximum = 4096;
  const limit = shape.type === 'text' ? shape.max_length ?? maximum : maximum;
  if (shape.type !== 'text' && !('allow_custom' in shape && shape.allow_custom)) return;
  if (draft.length <= limit) return;
  let count = 0;
  for (const _scalar of draft) {
    if (++count > limit) return limit;
  }
}
