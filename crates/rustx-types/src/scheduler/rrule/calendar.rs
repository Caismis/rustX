use chrono::{DateTime, Datelike, Days, Months, NaiveDate, Utc};

use super::{
    Frequency, RRule, rank,
    search::{Search, Segment, checkpoint},
    slot,
};

fn signed_match(values: &[i64], n: i64, total: i64) -> bool {
    values.binary_search(&n).is_ok() || values.binary_search(&(n - total - 1)).is_ok()
}

fn month_length(date: NaiveDate) -> i64 {
    let first = date.with_day(1).unwrap();
    (first + Months::new(1) - first).num_days()
}

fn year_length(date: NaiveDate) -> i64 {
    if date.leap_year() { 366 } else { 365 }
}

/// Week one contains at least four days in the new year. Its fourth day
/// determines the week year, including at either end of a calendar year.
fn week_number(fourth_day: NaiveDate) -> i64 {
    i64::from(fourth_day.ordinal0() / 7 + 1)
}

fn date_at(seconds: i64) -> NaiveDate {
    DateTime::<Utc>::from_timestamp(seconds, 0)
        .expect("four-digit wall date")
        .date_naive()
}

fn midnight(date: NaiveDate) -> i64 {
    date.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp()
}

impl RRule {
    fn matches(&self, date: NaiveDate) -> bool {
        if !self.months.is_empty() && self.months.binary_search(&i64::from(date.month())).is_err() {
            return false;
        }
        if !self.month_days.is_empty()
            && !signed_match(&self.month_days, i64::from(date.day()), month_length(date))
        {
            return false;
        }
        if !self.year_days.is_empty()
            && !signed_match(
                &self.year_days,
                i64::from(date.ordinal()),
                year_length(date),
            )
        {
            return false;
        }
        if !self.weeks.is_empty() {
            let fourth = date.week(self.week_start).first_day() + Days::new(3);
            let dec28 = NaiveDate::from_ymd_opt(fourth.year(), 12, 28).unwrap();
            let last = dec28.week(self.week_start).first_day() + Days::new(3);
            if !signed_match(&self.weeks, week_number(fourth), week_number(last)) {
                return false;
            }
        }
        if self.weekdays.iter().all(Vec::is_empty) {
            return true;
        }
        let entries = &self.weekdays[slot(i64::from(date.weekday().num_days_from_monday()))];
        if entries.is_empty() {
            return false;
        }
        if entries.binary_search(&0).is_ok() {
            return true;
        }
        let (day, total) = if self.frequency == Frequency::Yearly && self.months.is_empty() {
            (i64::from(date.ordinal()), year_length(date))
        } else {
            (i64::from(date.day()), month_length(date))
        };
        entries.binary_search(&((day - 1) / 7 + 1)).is_ok()
            || entries.binary_search(&(-1 - (total - day) / 7)).is_ok()
    }

    /// DSH validates positions against a structural upper bound, before
    /// ignoring positions that happen to be absent in a shorter period.
    pub(super) fn validate_positions(&mut self) -> Result<(), String> {
        if self.positions.is_empty() {
            return Ok(());
        }
        let size = |values: &[i64]| if values.is_empty() { 366 } else { values.len() };
        let weekdays = |repeats| {
            if self.weekdays.iter().all(Vec::is_empty) {
                return 366;
            }
            self.weekdays
                .iter()
                .flatten()
                .map(|&n| if n == 0 { repeats } else { 1 })
                .sum::<usize>()
        };
        let days = match self.frequency {
            Frequency::Yearly => {
                let months = self.months.len();
                let by_day = if months == 0 {
                    weekdays(53)
                } else {
                    months * weekdays(5)
                };
                let max_days = if months == 0 {
                    366
                } else {
                    (31 * months).min(366)
                };
                let by_month_day = if months == 0 { 12 } else { months };
                max_days
                    .min(by_day)
                    .min(size(&self.year_days))
                    .min(9 * size(&self.weeks))
                    .min(by_month_day * size(&self.month_days))
            }
            Frequency::Monthly => 31.min(size(&self.month_days)).min(weekdays(5)),
            Frequency::Weekly => 7.min(weekdays(1)),
            _ => 1,
        };
        if self
            .positions
            .iter()
            .any(|n| n.abs() > rank(days * self.times.len()))
        {
            return Err("BYSETPOS exceeds the number of candidates in a period".into());
        }
        if self.frequency == Frequency::Daily {
            let mut selected = Vec::new();
            self.select_positions(rank(self.times.len()), &mut selected);
            self.times = selected.into_iter().map(|i| self.times[slot(i)]).collect();
            self.positions.clear();
        }
        Ok(())
    }

    fn select_positions(&self, size: i64, selected: &mut Vec<i64>) {
        selected.clear();
        for &n in &self.positions {
            let index = if n > 0 { n - 1 } else { size + n };
            if (0..size).contains(&index) {
                selected.push(index);
            }
        }
        selected.sort_unstable();
        selected.dedup();
    }

    /// Number of whole frequency periods from the one containing DTSTART.
    fn period(&self, date: NaiveDate) -> i64 {
        let start = self.start.date();
        match self.frequency {
            Frequency::Daily => (date - start).num_days(),
            Frequency::Weekly => (date - start.week(self.week_start).first_day()).num_days() / 7,
            Frequency::Monthly => {
                i64::from(date.year() - start.year()) * 12 + i64::from(date.month())
                    - i64::from(start.month())
            }
            Frequency::Yearly => i64::from(date.year() - start.year()),
            _ => unreachable!("subdaily runs use fixed wall steps"),
        }
    }

    fn period_dates(&self, index: i64) -> (NaiveDate, NaiveDate) {
        let index = u32::try_from(index).expect("period in four-digit calendar");
        let start = self.start.date();
        match self.frequency {
            Frequency::Daily => {
                let date = start + Days::new(u64::from(index));
                (date, date + Days::new(1))
            }
            Frequency::Weekly => {
                let first =
                    start.week(self.week_start).first_day() + Days::new(7 * u64::from(index));
                // The reference truncates its initial week at DTSTART before BYSETPOS.
                (first.max(start), first + Days::new(7))
            }
            Frequency::Monthly => {
                let first = start.with_day(1).unwrap() + Months::new(index);
                (first, first + Months::new(1))
            }
            Frequency::Yearly => {
                let year = start.year() + i32::try_from(index).expect("four-digit year");
                (
                    NaiveDate::from_yo_opt(year, 1).unwrap(),
                    NaiveDate::from_yo_opt(year + 1, 1).unwrap(),
                )
            }
            _ => unreachable!("subdaily runs use fixed wall steps"),
        }
    }

    // After a whole Gregorian cycle of empty aligned periods the wall pattern
    // must repeat. Count each period just once across offset changes, and
    // restart the proof if a skipped date hid a period. Gaps alone prove nothing.
    fn always_empty(&self, search: &mut Search, index: i64) -> bool {
        // The initial weekly period can be truncated before position selection.
        if index == 0 && self.frequency == Frequency::Weekly {
            return false;
        }
        let cycle = match self.frequency {
            Frequency::Daily => 146_097,
            Frequency::Weekly => 20_871,
            Frequency::Monthly => 4_800,
            Frequency::Yearly => 400,
            _ => unreachable!("subdaily runs have no filters"),
        };
        let length = match search.empty_periods {
            Some((last, _)) if last == index => return false,
            Some((last, n)) if (last - index).abs() == self.interval => n + 1,
            _ => 1,
        };
        search.empty_periods = Some((index, length));
        length >= cycle
    }

    pub(super) fn calendar_run(
        &self,
        segment: &Segment,
        search: &mut Search,
        cancelled: &mut impl FnMut() -> bool,
    ) -> Result<bool, String> {
        let low = self.period(date_at(segment.wall.start));
        let high = self.period(date_at(segment.wall.end - 1));
        let mut first = (low + self.interval - 1) / self.interval * self.interval;
        let mut last = high / self.interval * self.interval;
        let mut days = Vec::new();
        let mut selected = Vec::new();
        while first <= last {
            checkpoint(cancelled)?;
            let index = if search.reverse() { last } else { first };
            if search.reverse() {
                last -= self.interval;
            } else {
                first += self.interval;
            }
            let (start, end) = self.period_dates(index);
            days.clear();
            days.extend(
                start
                    .iter_days()
                    .take_while(|&day| day < end)
                    .filter(|&day| self.matches(day))
                    .map(midnight),
            );
            // Index the product of matching days and clock times without
            // materializing it. BYSETPOS applies to this full wall period
            // before clipping to the valid portion of a timezone segment.
            let slots = rank(self.times.len());
            let size = rank(days.len()) * slots;
            if !self.positions.is_empty() {
                self.select_positions(size, &mut selected);
            }
            if days.is_empty() || (!self.positions.is_empty() && selected.is_empty()) {
                if self.always_empty(search, index) {
                    return Ok(true);
                }
                continue;
            }
            search.empty_periods = None;
            let before = |wall| {
                let d = days.partition_point(|&s| s + 86_400 <= wall);
                rank(d) * slots
                    + days
                        .get(d)
                        .map_or(0, |&s| rank(self.times.partition_point(|&t| s + t < wall)))
            };
            let at = |i: i64| days[slot(i / slots)] + self.times[slot(i % slots)] - segment.offset;
            let range = before(segment.wall.start)..before(segment.wall.end);
            let done = if self.positions.is_empty() {
                search.visit(range, at)
            } else {
                let from = rank(selected.partition_point(|&i| i < range.start));
                let to = rank(selected.partition_point(|&i| i < range.end));
                search.visit(from..to, |i| at(selected[slot(i)]))
            };
            if done {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
