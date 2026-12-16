/** Read positive decimal seconds without passing an exact duration through binary64. */
export function positiveSeconds(text: string, maxMilliseconds = 18_446_744_073_709_551_615n): string | undefined {
  const match = /^(\d{0,17})(?:\.(\d{0,3}))?$/.exec(text);
  if (!match) return undefined;
  const whole = BigInt(match[1] || '0');
  const fraction = (match[2] ?? '').replace(/0+$/, '');
  const milliseconds = whole * 1000n + BigInt(fraction.padEnd(3, '0'));
  if (milliseconds === 0n || milliseconds > maxMilliseconds) return undefined;
  return fraction ? `${whole}.${fraction}` : String(whole);
}
