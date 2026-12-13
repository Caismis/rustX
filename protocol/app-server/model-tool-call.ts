/** Display the business input separately from the optional approval request. */
export interface ModelToolCall {
  readonly arguments: Record<string, unknown>;
  readonly elevation_reason?: unknown;
}
const object = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === 'object' && !Array.isArray(value);

export function modelToolCall(value: unknown): ModelToolCall | undefined {
  if (!object(value)) return undefined;
  const { elevation_reason, ...input } = value;
  return { arguments: input, elevation_reason };
}

/** Incomplete streaming JSON has no business-argument projection yet. */
export function parseModelToolCall(raw: string): ModelToolCall | undefined {
  try { return modelToolCall(JSON.parse(raw)); } catch { return undefined; }
}
