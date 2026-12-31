export function modelToolCall(value: unknown): Record<string, unknown> | undefined {
  if (value !== null && typeof value === 'object' && !Array.isArray(value)) return value as Record<string, unknown>;
}

export function parseModelToolCall(raw: string): Record<string, unknown> | undefined {
  try { return modelToolCall(JSON.parse(raw)); } catch { return undefined; }
}
