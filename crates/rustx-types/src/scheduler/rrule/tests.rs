use chrono::{DateTime, Duration, Utc};

use super::RRule;

fn at(value: &str) -> DateTime<Utc> {
    value.parse().unwrap()
}

fn rule(start: &str, parts: &str) -> RRule {
    RRule::parse(&format!("DTSTART{start}\nRRULE:{parts}")).unwrap()
}

/// Check both sides of every boundary, including exhaustion after the last.
fn sequence(rule: &RRule, expected: &[&str]) {
    let mut previous = None;
    let mut after = at("0001-01-01T00:00:00Z");
    for &text in expected {
        let instant = at(text);
        assert_eq!(rule.next_after(after).unwrap(), Some(instant), "{text}");
        assert_eq!(
            rule.latest_at_or_before(instant - Duration::milliseconds(1))
                .unwrap(),
            previous,
            "{text}"
        );
        assert_eq!(
            rule.latest_at_or_before(instant).unwrap(),
            Some(instant),
            "{text}"
        );
        previous = Some(instant);
        after = instant;
    }
    assert_eq!(rule.next_after(after).unwrap(), None);
    assert_eq!(
        rule.latest_at_or_before(at("9999-12-31T23:59:59Z"))
            .unwrap(),
        previous
    );
}

#[test]
fn two_lines_require_a_real_datetime_and_explicit_zone() {
    for start in [
        "DTSTART:20260229T100000Z",
        "DTSTART:20260431T100000Z",
        "DTSTART:20260101T240000Z",
        "DTSTART:20260101T006000Z",
        "DTSTART:20260101T000060Z",
        "DTSTART:00990101T000000Z",
        "DTSTART:20261215",
        "DTSTART:20261215T090000",
        "DTSTART:20261215T090000+0800",
        "DTSTART;TZID=UTC:20261215T090000Z",
        "DTSTART;TZID=Etc/Unknown:20261215T090000",
        "DTSTART;TZID=Invalid/Nowhere:20261215T090000",
        "DTSTART;TZID=+08:20261215T090000",
        "DTSTART;TZID=America/New_York:20260308T023000",
        "DTSTART;TZID=Pacific/Apia:20111230T120000",
        "RDATE:20260101T000000Z",
        "DTSTART;VALUE=DATE:20260101",
        "BEGIN:VTIMEZONE",
    ] {
        assert!(
            RRule::parse(&format!("{start}\nRRULE:FREQ=DAILY")).is_err(),
            "{start}"
        );
    }
    let input = "DTSTART:20260101T010203Z\r\nRRULE:FREQ=DAILY";
    assert_eq!(RRule::parse(input).unwrap().timezone(), "UTC");
    for extra in [
        "DTSTART:20260101T010203Z",
        "RRULE:FREQ=DAILY",
        "RDATE:20260102T010203Z",
        "EXDATE:20260101T010203Z",
        "EXRULE:FREQ=DAILY",
    ] {
        assert!(
            RRule::parse(&format!("{input}\n{extra}")).is_err(),
            "{extra}"
        );
    }
    assert!(RRule::parse("RRULE:FREQ=DAILY").is_err());
}

#[test]
fn strict_fields_ranges_duplicates_and_combinations() {
    for parts in [
        "",
        "COUNT=1",
        "FREQ=SECONDLY",
        "FREQ=daily",
        "FREQ=DAILY;FREQ=WEEKLY",
        "FREQ=DAILY;",
        "FREQ=DAILY;BYEASTER=0",
        "FREQ=DAILY;COUNT=0",
        "FREQ=DAILY;COUNT=+1",
        "FREQ=DAILY;INTERVAL=-1",
        "FREQ=DAILY;INTERVAL=0",
        "FREQ=DAILY;INTERVAL=2147483648",
        "FREQ=DAILY;WKST=1SU",
        "FREQ=DAILY;UNTIL=20260229T000000Z",
        "FREQ=DAILY;UNTIL=20260101T000000",
        "FREQ=DAILY;COUNT=1;UNTIL=20260101T000000Z",
        "FREQ=DAILY;BYHOUR=2,02",
        "FREQ=DAILY;BYHOUR=-0",
        "FREQ=DAILY;BYHOUR=24",
        "FREQ=DAILY;BYMINUTE=60",
        "FREQ=DAILY;BYMINUTE=1,",
        "FREQ=DAILY;BYSECOND=60",
        "FREQ=DAILY;BYSECOND=0,1",
        "FREQ=DAILY;BYMONTH=13",
        "FREQ=DAILY;BYMONTH=0",
        "FREQ=DAILY;BYDAY=TH,TH",
        "FREQ=MINUTELY;BYSECOND=0",
        "FREQ=HOURLY;BYDAY=TU",
        "FREQ=MONTHLY;BYYEARDAY=1",
        "FREQ=MONTHLY;BYWEEKNO=-1",
        "FREQ=WEEKLY;BYMONTHDAY=1",
        "FREQ=DAILY;BYDAY=1MO",
        "FREQ=YEARLY;BYDAY=1MO;BYWEEKNO=2",
        "FREQ=YEARLY;BYDAY=1TU,+1TU",
        "FREQ=YEARLY;BYDAY=01TU",
        "FREQ=YEARLY;BYDAY=0FR",
        "FREQ=YEARLY;BYDAY=54SA",
        "FREQ=YEARLY;BYDAY=1☃",
        "FREQ=YEARLY;BYMONTHDAY=0",
        "FREQ=YEARLY;BYMONTHDAY=-32",
        "FREQ=YEARLY;BYYEARDAY=367",
        "FREQ=YEARLY;BYWEEKNO=-54",
        "FREQ=YEARLY;BYWEEKNO=0",
        "FREQ=MONTHLY;BYSETPOS=1",
        "FREQ=DAILY;BYHOUR=1,2;BYSETPOS=3",
        "FREQ=YEARLY;BYDAY=MO;BYSETPOS=0",
        "FREQ=YEARLY;BYDAY=MO;BYSETPOS=-367",
    ] {
        let expression = format!("DTSTART:20250101T000000Z\nRRULE:{parts}");
        assert!(RRule::parse(&expression).is_err(), "{parts}");
    }
}

#[test]
fn defaults_and_first_partial_week_are_anchored_to_dtstart() {
    let shanghai = rule(";TZID=Asia/Shanghai:20261214T090013", "FREQ=WEEKLY;COUNT=2");
    assert_eq!(shanghai.timezone(), "Asia/Shanghai");
    sequence(&shanghai, &["2026-12-14T01:00:13Z", "2026-12-21T01:00:13Z"]);
    let start = ":20240103T123456Z";
    sequence(
        &rule(start, "FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,SU;COUNT=2"),
        &["2024-01-07T12:34:56Z", "2024-01-15T12:34:56Z"],
    );
    sequence(
        &rule(start, "FREQ=WEEKLY;INTERVAL=2;WKST=SU;BYDAY=SU,MO;COUNT=2"),
        &["2024-01-14T12:34:56Z", "2024-01-15T12:34:56Z"],
    );
    sequence(
        &rule(start, "FREQ=WEEKLY;BYDAY=MO,FR;BYSETPOS=1;COUNT=2"),
        &["2024-01-05T12:34:56Z", "2024-01-08T12:34:56Z"],
    );
    sequence(
        &rule(":20240131T000000Z", "FREQ=MONTHLY;COUNT=3"),
        &[
            "2024-01-31T00:00:00Z",
            "2024-03-31T00:00:00Z",
            "2024-05-31T00:00:00Z",
        ],
    );
    sequence(
        &rule(":20240229T000000Z", "FREQ=YEARLY;COUNT=2"),
        &["2024-02-29T00:00:00Z", "2028-02-29T00:00:00Z"],
    );
}

#[test]
fn signed_selectors_and_week_years() {
    let start = ":20240101T000000Z";
    sequence(
        &rule(start, "FREQ=MONTHLY;BYDAY=FR;BYMONTHDAY=-1;COUNT=2"),
        &["2024-05-31T00:00:00Z", "2025-01-31T00:00:00Z"],
    );
    sequence(
        &rule(start, "FREQ=YEARLY;BYDAY=+2MO;COUNT=2"),
        &["2024-01-08T00:00:00Z", "2025-01-13T00:00:00Z"],
    );
    sequence(
        &rule(start, "FREQ=YEARLY;BYMONTH=2;BYDAY=-1FR;COUNT=2"),
        &["2024-02-23T00:00:00Z", "2025-02-28T00:00:00Z"],
    );
    sequence(
        &rule(start, "FREQ=YEARLY;BYYEARDAY=-1,60;COUNT=3"),
        &[
            "2024-02-29T00:00:00Z",
            "2024-12-31T00:00:00Z",
            "2025-03-01T00:00:00Z",
        ],
    );
    sequence(
        &rule(
            ":20191229T000000Z",
            "FREQ=YEARLY;BYWEEKNO=1;BYDAY=MO;COUNT=2",
        ),
        &["2019-12-30T00:00:00Z", "2021-01-04T00:00:00Z"],
    );
    sequence(
        &rule(
            ":20200101T000000Z",
            "FREQ=YEARLY;BYWEEKNO=-1;BYDAY=FR;COUNT=2",
        ),
        &["2021-01-01T00:00:00Z", "2021-12-31T00:00:00Z"],
    );
    sequence(
        &rule(
            ":20210101T000000Z",
            "FREQ=YEARLY;BYWEEKNO=1;WKST=SU;BYDAY=SU;COUNT=1",
        ),
        &["2021-01-03T00:00:00Z"],
    );
}

#[test]
fn set_positions_use_sorted_full_period_slots_and_deduplicate_aliases() {
    sequence(
        &rule(
            ":20240101T102005Z",
            "FREQ=DAILY;BYHOUR=12,9;BYMINUTE=40,0;BYSECOND=3;BYSETPOS=4,-1,1;COUNT=3",
        ),
        &[
            "2024-01-01T12:40:03Z",
            "2024-01-02T09:00:03Z",
            "2024-01-02T12:40:03Z",
        ],
    );
    sequence(
        &rule(
            ":20240501T090000Z",
            "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1;COUNT=2",
        ),
        &["2024-05-31T09:00:00Z", "2024-06-28T09:00:00Z"],
    );
    sequence(
        &rule(
            ":20240102T090000Z",
            "FREQ=MONTHLY;BYMONTHDAY=1,5;BYSETPOS=1;COUNT=1",
        ),
        &["2024-02-01T09:00:00Z"],
    );
}

#[test]
fn gaps_skip_wall_slots_before_counting_and_until_is_inclusive_utc() {
    sequence(
        &rule(
            ";TZID=America/New_York:20260307T023000",
            "FREQ=DAILY;BYHOUR=3,1,2;BYSETPOS=2;COUNT=2",
        ),
        &["2026-03-07T07:30:00Z", "2026-03-09T06:30:00Z"],
    );
    sequence(
        &rule(
            ";TZID=America/New_York:20260308T013000",
            "FREQ=HOURLY;UNTIL=20260308T073000Z",
        ),
        &["2026-03-08T06:30:00Z", "2026-03-08T07:30:00Z"],
    );
    sequence(
        &rule(
            ";TZID=Australia/Lord_Howe:20261004T014500",
            "FREQ=MINUTELY;INTERVAL=15;COUNT=3",
        ),
        &[
            "2026-10-03T15:15:00Z",
            "2026-10-03T15:30:00Z",
            "2026-10-03T15:45:00Z",
        ],
    );
    sequence(
        &rule(";TZID=Pacific/Apia:20111229T090000", "FREQ=DAILY;COUNT=3"),
        &[
            "2011-12-29T19:00:00Z",
            "2011-12-30T19:00:00Z",
            "2011-12-31T19:00:00Z",
        ],
    );
    sequence(
        &rule(":20240101T120000Z", "FREQ=DAILY;UNTIL=20240101T115959Z"),
        &[],
    );
}

#[test]
fn reverse_search_keeps_positions_relative_to_the_month_across_a_gap() {
    let sundays = rule(
        ";TZID=America/New_York:20260101T020000",
        "FREQ=MONTHLY;BYDAY=SU;BYHOUR=2,3;BYSETPOS=3",
    );
    // The third wall time is 02:00 on the second Sunday, missing in March.
    let after_gap = at("2026-03-08T07:30:00Z");
    assert_eq!(
        sundays.latest_at_or_before(after_gap).unwrap(),
        Some(at("2026-02-08T07:00:00Z"))
    );
    assert_eq!(
        sundays.next_after(after_gap).unwrap(),
        Some(at("2026-04-12T06:00:00Z"))
    );
}

#[test]
fn repeated_hour_fires_once_even_when_the_query_is_inside_the_second_pass() {
    let start = ";TZID=America/New_York:20261101T013000";
    sequence(
        &rule(start, "FREQ=MINUTELY;INTERVAL=15;COUNT=4"),
        &[
            "2026-11-01T05:30:00Z",
            "2026-11-01T05:45:00Z",
            "2026-11-01T07:00:00Z",
            "2026-11-01T07:15:00Z",
        ],
    );
    let minutes = rule(start, "FREQ=MINUTELY;INTERVAL=15");
    let during = at("2026-11-01T06:10:00Z");
    assert_eq!(
        minutes.latest_at_or_before(during).unwrap(),
        Some(at("2026-11-01T05:45:00Z"))
    );
    assert_eq!(
        minutes.next_after(during).unwrap(),
        Some(at("2026-11-01T07:00:00Z"))
    );
}

#[test]
fn distant_horizons_jump_and_count_only_valid_instants() {
    let start = at("0100-01-01T00:00:00Z");
    let minutes = rule(":01000101T000000Z", "FREQ=MINUTELY;COUNT=2000000000");
    let last = start + Duration::minutes(1_999_999_999);
    let mut checks = 0;
    let answer = minutes.next_after_cancellable(last - Duration::milliseconds(1), || {
        checks += 1;
        checks > 5
    });
    assert_eq!(answer.unwrap(), Some(last));
    assert_eq!(minutes.next_after(last).unwrap(), None);
    assert_eq!(
        minutes
            .latest_at_or_before(at("9999-12-31T23:59:59Z"))
            .unwrap(),
        Some(last)
    );
    sequence(
        &rule(":20001231T235959Z", "FREQ=YEARLY;INTERVAL=7999"),
        &["2000-12-31T23:59:59Z", "9999-12-31T23:59:59Z"],
    );
    let new_york = rule(";TZID=America/New_York:20260101T090000", "FREQ=DAILY");
    assert_eq!(
        new_york.next_after(at("2400-07-01T12:00:00Z")).unwrap(),
        Some(at("2400-07-01T13:00:00Z"))
    );
}

#[test]
fn dense_products_are_indexed_without_candidate_quotas() {
    let list = |n: i32| {
        (0..n)
            .rev()
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",")
    };
    let parts = format!(
        "FREQ=YEARLY;BYDAY=MO,TU,WE,TH,FR,SA,SU;BYHOUR={};BYMINUTE={};COUNT=527041",
        list(24),
        list(60)
    );
    let dense = rule(":20240101T000000Z", &parts);
    assert_eq!(
        dense.next_after(at("2024-12-31T23:59:00Z")).unwrap(),
        Some(at("2025-01-01T00:00:00Z"))
    );
    assert_eq!(dense.next_after(at("2025-01-01T00:00:00Z")).unwrap(), None);
}

#[test]
fn interruption_is_distinct_from_an_empty_rule_or_an_elapsed_count() {
    let impossible = rule(":20240101T000000Z", "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30");
    let now = at("2026-01-01T00:00:00Z");
    let mut checks = 0;
    let error = impossible
        .next_after_cancellable(now, || {
            checks += 1;
            checks == 10
        })
        .unwrap_err();
    assert!(error.contains("cancelled"));
    assert_eq!(impossible.next_after(now).unwrap(), None);
    let once = rule(":20240101T000000Z", "FREQ=DAILY;COUNT=1");
    assert!(once.latest_at_or_before_cancellable(now, || true).is_err());
    assert_eq!(once.next_after(now).unwrap(), None);
    assert_eq!(
        once.latest_at_or_before(now).unwrap(),
        Some(at("2024-01-01T00:00:00Z"))
    );
}
