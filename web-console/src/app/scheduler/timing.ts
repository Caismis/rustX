/** The native parser validates calendar dates, time zones and recurrence semantics. */
export function defaultRule(now = new Date()) {
  const day = [now.getFullYear(), String(now.getMonth() + 1).padStart(2, '0'), String(now.getDate()).padStart(2, '0')].join('');
  return 'DTSTART;TZID=' + Intl.DateTimeFormat().resolvedOptions().timeZone + ':' + day + 'T090000\nRRULE:FREQ=DAILY';
}

export function explicitRule(rule: string) {
  return /^DTSTART(?:;TZID=[^:\s]+:\d{8}T\d{6}|:\d{8}T\d{6}Z)\r?\nRRULE:[^\r\n]+$/i.test(rule);
}

export function displayInstant(value: string, locale: string, now = Date.now()) {
  const date = new Date(value);
  if (!Number.isFinite(date.getTime())) return { absolute: value, relative: '' };
  const difference = date.getTime() - now;
  const magnitude = Math.abs(difference);
  const unit: Intl.RelativeTimeFormatUnit = magnitude >= 86_400_000 ? 'day' : magnitude >= 3_600_000 ? 'hour' : magnitude >= 60_000 ? 'minute' : 'second';
  const scale = unit === 'day' ? 86_400_000 : unit === 'hour' ? 3_600_000 : unit === 'minute' ? 60_000 : 1000;
  return { absolute: new Intl.DateTimeFormat(locale, { year: date.getFullYear() === new Date(now).getFullYear() ? undefined : 'numeric', month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit', hourCycle: 'h23' }).format(date),
    relative: new Intl.RelativeTimeFormat(locale, { numeric: 'auto' }).format(Math.round(difference / scale), unit) };
}
