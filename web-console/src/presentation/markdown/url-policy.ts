/** Validated explicit remote HTTPS URL, else undefined.
 * Relative and same-origin paths, local files and executable schemes never
 * qualify. Links and automatic image loads share this policy. */
export function httpsUrl(value: unknown): string | undefined {
  if (typeof value !== 'string') return undefined
  const trimmed = value.trim()
  if (!/^https:\/\//i.test(trimmed)) return undefined
  try {
    const parsed = new URL(trimmed)
    return parsed.protocol === 'https:' ? parsed.href : undefined
  } catch {
    return undefined
  }
}
