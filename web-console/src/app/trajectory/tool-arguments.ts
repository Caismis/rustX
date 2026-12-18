import { parseTree, type ParseError } from 'jsonc-parser';
import type { TracePreview } from '../../../../protocol/app-server/v100';

/** Slicing the original JSON preserves numeric tokens and incomplete value prefixes. */
export function modelToolArgumentPreview(preview: TracePreview | null | undefined): string | undefined {
  if (!preview) return;
  const errors: ParseError[] = [];
  const tree = parseTree(preview.text, errors, { disallowComments: true });
  if (tree?.type !== 'object' || errors.length && !preview.truncated) return;
  const names = new Set<string>();
  const fields: string[] = [];
  for (const property of tree.children ?? []) {
    const name: unknown = property.children?.[0]?.value;
    if (typeof name !== 'string' || names.has(name)) return;
    names.add(name);
    if (name === 'elevation_reason' || !property.children?.[1]) continue;
    fields.push(preview.text.slice(property.offset, property.offset + property.length));
  }
  if (preview.truncated && !fields.length) return;
  return '{' + fields.join(',') + (errors.length ? '' : '}');
}
