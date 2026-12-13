use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, NaiveDateTime, Timelike, Weekday};
use jiff::tz::{TimeZone, TimeZoneDatabase};

use super::{Frequency, Limit, RRule, search::wall_segments, slot};

const PARTS: [&str; 14] = [
    "FREQ",
    "INTERVAL",
    "COUNT",
    "UNTIL",
    "WKST",
    "BYSECOND",
    "BYMINUTE",
    "BYHOUR",
    "BYDAY",
    "BYMONTHDAY",
    "BYYEARDAY",
    "BYWEEKNO",
    "BYMONTH",
    "BYSETPOS",
];

type Parts<'a> = BTreeMap<&'a str, &'a str>;

fn basic_time(text: &str, field: &str) -> Result<NaiveDateTime, String> {
    let invalid = || format!("{field} requires a real YYYYMMDDTHHMMSS time in years 0100–9999");
    if text.len() != 15
        || !text.bytes().enumerate().all(|(i, b)| {
            if i == 8 {
                b == b'T'
            } else {
                b.is_ascii_digit()
            }
        })
    {
        return Err(invalid());
    }
    let time = NaiveDateTime::parse_from_str(text, "%Y%m%dT%H%M%S").map_err(|_| invalid())?;
    // Chrono represents a leap second as a fractional second above 999,999,999.
    if time.year() < 100 || time.nanosecond() != 0 {
        return Err(invalid());
    }
    Ok(time)
}

fn utc_time(text: &str, field: &str) -> Result<NaiveDateTime, String> {
    let basic = text
        .strip_suffix('Z')
        .ok_or_else(|| format!("{field} requires UTC with Z"))?;
    basic_time(basic, field)
}

fn start(line: &str) -> Result<(TimeZone, NaiveDateTime, i64), String> {
    if let Some(value) = line.strip_prefix("DTSTART:") {
        let wall = utc_time(value, "DTSTART")?;
        return Ok((TimeZone::UTC, wall, wall.and_utc().timestamp()));
    }
    let (id, value) = line
        .strip_prefix("DTSTART;TZID=")
        .and_then(|s| s.split_once(':'))
        .ok_or("DTSTART requires UTC with Z or a local time with an explicit TZID")?;
    let zone = TimeZoneDatabase::bundled()
        .get(id)
        .ok()
        .filter(|zone| zone.iana_name().is_some() && (id == "UTC" || id.contains('/')))
        .ok_or("TZID must be UTC or a valid IANA Area/Location name")?;
    let wall = basic_time(value, "DTSTART")?;
    let seconds = wall.and_utc().timestamp();
    // IANA offsets are less than a day. Use the same fold/gap policy as the search.
    let instant = wall_segments(&zone, seconds - 86_400..seconds + 86_400, false)
        .find(|segment| segment.wall.contains(&seconds))
        .ok_or("DTSTART falls in a time zone gap")?;
    Ok((zone, wall, seconds - instant.offset))
}

fn parts(line: &str) -> Result<Parts<'_>, String> {
    let rule = line
        .strip_prefix("RRULE:")
        .ok_or("expected RRULE after DTSTART")?;
    let mut fields = Parts::new();
    for item in rule.split(';') {
        let (key, value) = item
            .split_once('=')
            .ok_or("RRULE fields require KEY=value")?;
        if !PARTS.contains(&key) {
            return Err("unsupported RRULE field".into());
        }
        if value.is_empty() || fields.insert(key, value).is_some() {
            return Err(format!("{key} must be nonempty and unique"));
        }
    }
    Ok(fields)
}

fn positive(fields: &Parts<'_>, key: &str) -> Result<Option<i64>, String> {
    fields
        .get(key)
        .map(|value| {
            value
                .parse::<i32>()
                .ok()
                .filter(|&n| n > 0 && !value.starts_with('+'))
                .map(i64::from)
                .ok_or_else(|| format!("{key} requires a positive RFC integer"))
        })
        .transpose()
}

fn list(fields: &Parts<'_>, key: &str, min: i64, max: i64) -> Result<Vec<i64>, String> {
    let mut values = BTreeSet::new();
    if let Some(text) = fields.get(key) {
        for item in text.split(',') {
            let n = item
                .parse::<i64>()
                .ok()
                .filter(|n| (min..=max).contains(n))
                .filter(|&n| {
                    if min < 0 {
                        n != 0
                    } else {
                        !item.starts_with(['+', '-'])
                    }
                })
                .ok_or_else(|| format!("invalid {key} value"))?;
            if !values.insert(n) {
                return Err(format!("{key} values must be unique"));
            }
        }
    }
    Ok(values.into_iter().collect())
}

fn weekday(text: &str) -> Result<Weekday, String> {
    match text {
        "MO" => Ok(Weekday::Mon),
        "TU" => Ok(Weekday::Tue),
        "WE" => Ok(Weekday::Wed),
        "TH" => Ok(Weekday::Thu),
        "FR" => Ok(Weekday::Fri),
        "SA" => Ok(Weekday::Sat),
        "SU" => Ok(Weekday::Sun),
        _ => Err("invalid RRULE weekday".into()),
    }
}

fn weekdays(fields: &Parts<'_>, monthly_or_yearly: bool) -> Result<[Vec<i64>; 7], String> {
    let mut days: [Vec<i64>; 7] = Default::default();
    if let Some(text) = fields.get("BYDAY") {
        for selector in text.split(',') {
            if !selector.is_ascii() || selector.len() < 2 {
                return Err("invalid BYDAY selector".into());
            }
            let (prefix, code) = selector.split_at(selector.len() - 2);
            let ordinal = if prefix.is_empty() {
                0
            } else {
                if !monthly_or_yearly || fields.contains_key("BYWEEKNO") {
                    return Err("ordinal BYDAY requires MONTHLY or YEARLY without BYWEEKNO".into());
                }
                prefix
                    .parse::<i64>()
                    .ok()
                    .filter(|n| (-53..=53).contains(n) && *n != 0)
                    .filter(|_| !prefix.trim_start_matches(['+', '-']).starts_with('0'))
                    .ok_or("invalid BYDAY ordinal")?
            };
            let entries = &mut days[slot(i64::from(weekday(code)?.num_days_from_monday()))];
            match entries.binary_search(&ordinal) {
                Ok(_) => return Err("BYDAY values must be unique".into()),
                Err(index) => entries.insert(index, ordinal),
            }
        }
    }
    Ok(days)
}

fn times(fields: &Parts<'_>, start: NaiveDateTime) -> Result<Vec<i64>, String> {
    let mut hours = list(fields, "BYHOUR", 0, 23)?;
    let mut minutes = list(fields, "BYMINUTE", 0, 59)?;
    let seconds = list(fields, "BYSECOND", 0, 59)?;
    if seconds.len() > 1 {
        return Err("BYSECOND accepts only one value".into());
    }
    if hours.is_empty() {
        hours.push(i64::from(start.hour()));
    }
    if minutes.is_empty() {
        minutes.push(i64::from(start.minute()));
    }
    let second = seconds
        .first()
        .copied()
        .unwrap_or_else(|| i64::from(start.second()));
    let mut times = Vec::with_capacity(hours.len() * minutes.len());
    for hour in hours {
        for minute in &minutes {
            times.push(hour * 3600 + minute * 60 + second);
        }
    }
    Ok(times)
}

fn frequency(fields: &Parts<'_>) -> Result<Frequency, String> {
    let freq = match fields.get("FREQ").copied() {
        Some("MINUTELY") => Frequency::Minutely,
        Some("HOURLY") => Frequency::Hourly,
        Some("DAILY") => Frequency::Daily,
        Some("WEEKLY") => Frequency::Weekly,
        Some("MONTHLY") => Frequency::Monthly,
        Some("YEARLY") => Frequency::Yearly,
        _ => return Err("FREQ must be MINUTELY, HOURLY, DAILY, WEEKLY, MONTHLY or YEARLY".into()),
    };
    let by_parts = fields.keys().filter(|key| key.starts_with("BY")).count();
    if matches!(freq, Frequency::Minutely | Frequency::Hourly) && by_parts != 0 {
        return Err("MINUTELY and HOURLY do not support BY clauses".into());
    }
    if freq != Frequency::Yearly
        && (fields.contains_key("BYYEARDAY") || fields.contains_key("BYWEEKNO"))
    {
        return Err("BYYEARDAY and BYWEEKNO require YEARLY".into());
    }
    if !matches!(freq, Frequency::Monthly | Frequency::Yearly) && fields.contains_key("BYMONTHDAY")
    {
        return Err("BYMONTHDAY requires MONTHLY or YEARLY".into());
    }
    if fields.contains_key("BYSETPOS") && by_parts < 2 {
        return Err("BYSETPOS requires another BY clause".into());
    }
    Ok(freq)
}

pub(super) fn parse(expression: &str) -> Result<RRule, String> {
    let mut lines = expression.lines().map(str::trim).filter(|s| !s.is_empty());
    let (Some(first), Some(second), None) = (lines.next(), lines.next(), lines.next()) else {
        return Err("expected one DTSTART line followed by one RRULE line".into());
    };
    let (zone, start, start_utc) = start(first)?;
    let fields = parts(second)?;
    let frequency = frequency(&fields)?;
    let limit = match (positive(&fields, "COUNT")?, fields.get("UNTIL")) {
        (Some(_), Some(_)) => return Err("COUNT and UNTIL are mutually exclusive".into()),
        (Some(n), None) => Limit::Count(n),
        (None, Some(text)) => Limit::Until(utc_time(text, "UNTIL")?.and_utc().timestamp()),
        (None, None) => Limit::Unbounded,
    };
    let mut rule = RRule {
        zone,
        start,
        start_utc,
        frequency,
        limit,
        interval: positive(&fields, "INTERVAL")?.unwrap_or(1),
        week_start: weekday(fields.get("WKST").copied().unwrap_or("MO"))?,
        months: list(&fields, "BYMONTH", 1, 12)?,
        month_days: list(&fields, "BYMONTHDAY", -31, 31)?,
        year_days: list(&fields, "BYYEARDAY", -366, 366)?,
        weeks: list(&fields, "BYWEEKNO", -53, 53)?,
        weekdays: weekdays(
            &fields,
            matches!(frequency, Frequency::Monthly | Frequency::Yearly),
        )?,
        times: times(&fields, start)?,
        positions: list(&fields, "BYSETPOS", -366, 366)?,
    };
    if !["BYDAY", "BYMONTHDAY", "BYYEARDAY", "BYWEEKNO"]
        .iter()
        .any(|key| fields.contains_key(key))
    {
        if frequency == Frequency::Weekly {
            rule.weekdays[slot(i64::from(start.weekday().num_days_from_monday()))].push(0);
        }
        if matches!(frequency, Frequency::Monthly | Frequency::Yearly) {
            rule.month_days.push(i64::from(start.day()));
        }
        if frequency == Frequency::Yearly && rule.months.is_empty() {
            rule.months.push(i64::from(start.month()));
        }
    }
    rule.validate_positions()?;
    Ok(rule)
}
