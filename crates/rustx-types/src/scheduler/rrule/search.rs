use std::ops::Range;

use chrono::{DateTime, Utc};
use jiff::{Timestamp, tz::TimeZone};

use super::{Frequency, Limit, RRule, rank, slot};

// Exclusive end of both the four-digit UTC and local calendars, in Unix seconds.
const END: i64 = 253_402_300_800;
const DAY: i64 = 86_400;

pub(super) enum Query {
    Next(i64),
    Latest(i64),
}

pub(super) struct Segment {
    pub wall: Range<i64>,
    pub offset: i64,
}

fn timestamp(seconds: i64) -> Timestamp {
    // Jiff reserves room for every possible offset at the top of year 9999.
    // The final zone offset continues to the four-digit calendar boundary.
    Timestamp::from_second(seconds).unwrap_or(Timestamp::MAX)
}

/// Partition a UTC window into constant-offset runs. A forward transition
/// leaves a hole in wall time. At a backward transition remove the duplicate
/// part of the *later* run, even when the query starts inside the fold.
pub(super) fn wall_segments(
    zone: &TimeZone,
    mut utc: Range<i64>,
    reverse: bool,
) -> impl Iterator<Item = Segment> + '_ {
    std::iter::from_fn(move || {
        if utc.is_empty() {
            return None;
        }
        let anchor = if reverse { utc.end - 1 } else { utc.start };
        let at = timestamp(anchor);
        let offset = i64::from(zone.to_offset(at).seconds());
        let previous = zone
            .preceding(timestamp(anchor + 1))
            .next()
            .map(|t| t.timestamp().as_second());
        let range = if reverse {
            let start = previous.map_or(utc.start, |s| s.max(utc.start));
            let range = start..utc.end;
            utc.end = start;
            range
        } else {
            let end = zone
                .following(at)
                .next()
                .map_or(utc.end, |t| t.timestamp().as_second().min(utc.end));
            let range = utc.start..end;
            utc.start = end;
            range
        };
        let mut start = range.start + offset;
        if let Some(change) = previous {
            let before = zone.to_offset(timestamp(change - 1));
            start = start.max(change + i64::from(before.seconds()));
        }
        Some(Segment {
            wall: start..range.end + offset,
            offset,
        })
    })
}

/// A run is a sorted, random-access sequence. COUNT consumes whole runs, so
/// even the last minute of a centuries-long schedule can be found directly.
pub(super) struct Search {
    query: Query,
    remaining: Option<i64>,
    found: Option<i64>,
    pub empty_periods: Option<(i64, i64)>,
}

impl Search {
    pub fn reverse(&self) -> bool {
        self.remaining.is_none() && matches!(self.query, Query::Latest(_))
    }

    /// Consume a run. Return true as soon as the answer or exhaustion is known.
    pub fn visit(&mut self, indices: Range<i64>, at: impl Fn(i64) -> i64) -> bool {
        if indices.is_empty() {
            return false;
        }
        let mut begin = indices.start;
        let end = if let Some(n) = &mut self.remaining {
            let take = (*n).min(indices.end - begin);
            *n -= take;
            begin + take
        } else {
            indices.end
        };
        let last = at(end - 1);
        match self.query {
            Query::Latest(_) => {
                self.found = Some(last);
                if self.reverse() {
                    return true;
                }
            }
            Query::Next(target) if last >= target => {
                let mut high = end - 1;
                while begin < high {
                    let mid = begin + (high - begin) / 2;
                    if at(mid) < target {
                        begin = mid + 1;
                    } else {
                        high = mid;
                    }
                }
                self.found = Some(at(begin));
                return true;
            }
            Query::Next(_) => {}
        }
        self.remaining == Some(0)
    }
}

pub(super) fn checkpoint(cancelled: &mut impl FnMut() -> bool) -> Result<(), String> {
    if cancelled() {
        Err("RRULE computation cancelled or budget exhausted".into())
    } else {
        Ok(())
    }
}

impl RRule {
    pub(super) fn search(
        &self,
        query: Query,
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<Option<DateTime<Utc>>, String> {
        checkpoint(&mut cancelled)?;
        let mut utc = self.start_utc..END;
        let mut remaining = None;
        match self.limit {
            Limit::Until(until) => utc.end = utc.end.min(until + 1),
            Limit::Count(n) => remaining = Some(n),
            Limit::Unbounded => {}
        }
        match query {
            Query::Latest(bound) => utc.end = utc.end.min(bound + 1),
            Query::Next(target) if target >= utc.end => return Ok(None),
            Query::Next(target) if remaining.is_none() => utc.start = utc.start.max(target),
            Query::Next(_) => {}
        }
        let mut search = Search {
            query,
            remaining,
            found: None,
            empty_periods: None,
        };
        for mut segment in wall_segments(&self.zone, utc, search.reverse()) {
            checkpoint(&mut cancelled)?;
            segment.wall.end = segment.wall.end.min(END);
            if segment.wall.is_empty() {
                continue;
            }
            let done = match self.frequency {
                Frequency::Minutely | Frequency::Hourly => {
                    let unit = if self.frequency == Frequency::Minutely {
                        60
                    } else {
                        3600
                    };
                    let step = unit * self.interval;
                    let origin = self.start.and_utc().timestamp();
                    let before = |s| (s - origin + step - 1) / step;
                    search.visit(before(segment.wall.start)..before(segment.wall.end), |i| {
                        origin + i * step - segment.offset
                    })
                }
                Frequency::Daily
                    if self.months.is_empty() && self.weekdays.iter().all(Vec::is_empty) =>
                {
                    self.daily_run(&segment, &mut search)
                }
                _ => self.calendar_run(&segment, &mut search, &mut cancelled)?,
            };
            if done {
                break;
            }
        }
        search
            .found
            .map(|s| {
                DateTime::from_timestamp(s, 0)
                    .ok_or_else(|| "RRULE instant out of range".to_owned())
            })
            .transpose()
    }

    fn daily_run(&self, segment: &Segment, search: &mut Search) -> bool {
        let origin = self.start.and_utc().timestamp().div_euclid(DAY) * DAY;
        let step = self.interval * DAY;
        let slots = rank(self.times.len());
        let before = |s| {
            let elapsed = s - origin;
            elapsed / step * slots + rank(self.times.partition_point(|&t| t < elapsed % step))
        };
        search.visit(before(segment.wall.start)..before(segment.wall.end), |i| {
            origin + i / slots * step + self.times[slot(i % slots)] - segment.offset
        })
    }
}
