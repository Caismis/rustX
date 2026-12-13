//! The scheduler's two-line DTSTART/RRULE subset. Recurrences advance in local
//! wall time. Only valid, distinct instants participate in COUNT and UNTIL.

use chrono::{DateTime, NaiveDateTime, Utc, Weekday};
use jiff::tz::TimeZone;

mod calendar;
mod parse;
mod search;
#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Frequency {
    Minutely,
    Hourly,
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Debug, Clone, Copy)]
enum Limit {
    Count(i64),
    Until(i64),
    Unbounded,
}

/// A validated schedule anchored to an explicit IANA time zone or UTC.
#[derive(Debug, Clone)]
pub struct RRule {
    zone: TimeZone,
    start: NaiveDateTime,
    start_utc: i64,
    frequency: Frequency,
    interval: i64,
    limit: Limit,
    week_start: Weekday,
    months: Vec<i64>,
    month_days: Vec<i64>,
    year_days: Vec<i64>,
    weeks: Vec<i64>,
    // Indexed by weekday from Monday. Zero means every such weekday.
    weekdays: [Vec<i64>; 7],
    // Sorted seconds since local midnight, at most one entry per minute.
    times: Vec<i64>,
    positions: Vec<i64>,
}

// Calendar products have at most 366 × 1440 entries. Use signed ranks
// while combining them with Unix seconds, converting only at slice boundaries.
fn rank(n: usize) -> i64 {
    i64::try_from(n).expect("bounded calendar product")
}

fn slot(n: i64) -> usize {
    usize::try_from(n).expect("nonnegative calendar index")
}

impl RRule {
    /// Parse a DTSTART line and an RRULE line, including their calendar defaults.
    ///
    /// # Errors
    /// Returns a diagnostic for invalid syntax, zones, dates or combinations.
    pub fn parse(expression: &str) -> Result<Self, String> {
        parse::parse(expression)
    }

    /// The IANA identifier from DTSTART, or `UTC` for a Z timestamp.
    #[must_use]
    pub fn timezone(&self) -> &str {
        self.zone
            .iana_name()
            .expect("only named zones are accepted")
    }

    /// Find the first valid occurrence strictly after `after`.
    ///
    /// # Errors
    /// Returns a diagnostic if the search cannot be completed.
    pub fn next_after(&self, after: DateTime<Utc>) -> Result<Option<DateTime<Utc>>, String> {
        self.next_after_cancellable(after, || false)
    }

    /// Find the last valid occurrence at or before `at`.
    ///
    /// # Errors
    /// Returns a diagnostic if the search cannot be completed.
    pub fn latest_at_or_before(&self, at: DateTime<Utc>) -> Result<Option<DateTime<Utc>>, String> {
        self.latest_at_or_before_cancellable(at, || false)
    }

    /// Like [`Self::next_after`], checking a caller-owned cancellation signal or budget.
    ///
    /// # Errors
    /// Interruption is an error, distinct from an exhausted recurrence.
    pub fn next_after_cancellable(
        &self,
        after: DateTime<Utc>,
        cancelled: impl FnMut() -> bool,
    ) -> Result<Option<DateTime<Utc>>, String> {
        self.search(search::Query::Next(after.timestamp() + 1), cancelled)
    }

    /// Like [`Self::latest_at_or_before`], with cooperative cancellation.
    ///
    /// # Errors
    /// Interruption is an error, distinct from an exhausted recurrence.
    pub fn latest_at_or_before_cancellable(
        &self,
        at: DateTime<Utc>,
        cancelled: impl FnMut() -> bool,
    ) -> Result<Option<DateTime<Utc>>, String> {
        self.search(search::Query::Latest(at.timestamp()), cancelled)
    }
}
