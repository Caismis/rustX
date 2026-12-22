import type { AnswerSpecification } from './v104.ts';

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

// Never turn arbitrary prompt text or a credential-bearing URL into a browser action.
export function externalDestination(value?: string | null): URL | undefined {
  if (!value || value.length > 4096 || !/^https:\/\/[^/?#@]+(?:[/?#]|$)/.test(value)
    || /[^!-~]|\\/.test(value)) return;
  const url = URL.parse(value);
  if (url && !url.username && !url.password) return url;
}

export function hasObviousEmailTypo(value: string): boolean {
  const separator = value.lastIndexOf('@');
  if (separator < 1 || separator === value.length - 1) return true;
  const local = value.slice(0, separator);
  const host = value.slice(separator + 1);
  return (!local.startsWith('"') && /[\s@]|^\.|\.$|\.\./.test(local))
    || /[\s@]|^\.|\.$|\.\./.test(host);
}
