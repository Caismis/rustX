type RawJson = { readonly rawJSON: string };
declare global {
  interface JSON {
    rawJSON(source: string): RawJson;
    isRawJSON(value: unknown): value is RawJson;
  }
}

export function parseJson(text: string): unknown {
  return JSON.parse(text, (_key: string, value: unknown, context?: { source?: string }) =>
    typeof value === 'number' && context?.source !== undefined && JSON.stringify(value) !== context.source
      ? JSON.rawJSON(context.source) : value);
}
