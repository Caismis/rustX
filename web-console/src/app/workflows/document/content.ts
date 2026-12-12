import type { Value } from './model';

/** Maximum page size in runtime/workflow/content.rs (one artifact chunk). */
export const CONTENT_PAGE_BYTES = 65_536;

type ContentLiteral =
  | { type: 'inline'; text: string }
  | { type: 'artifact'; artifact_id: string; bytes: number; sha256: string };

/** Only project exact tagged literals into individual fields. An unfinished
 * or malformed payload stays editable as JSON, without losing extra keys. */
export function contentLiteral(source: Value): ContentLiteral | undefined {
  if (source.type !== 'literal') return;
  const value = source.value;
  if (!value || typeof value !== 'object' || !('type' in value)) return;
  if (value.type === 'inline' && Object.keys(value).length === 2 && 'text' in value && typeof value.text === 'string') {
    return { type: 'inline', text: value.text };
  }
  if (value.type === 'artifact' && Object.keys(value).length === 4
    && 'artifact_id' in value && typeof value.artifact_id === 'string'
    && 'bytes' in value && typeof value.bytes === 'number'
    && 'sha256' in value && typeof value.sha256 === 'string') {
    return { type: 'artifact', artifact_id: value.artifact_id, bytes: value.bytes, sha256: value.sha256 };
  }
}
