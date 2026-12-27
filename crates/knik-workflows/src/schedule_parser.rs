//! When a schedule described in plain English runs first, how often it repeats, and when it runs next.

use std::sync::LazyLock;

use chrono::{DateTime, Datelike, Days, FixedOffset, NaiveDate, NaiveTime, TimeDelta, Timelike, Utc, Weekday};
use knik_core::timezone::Zone;
use regex::Regex;

const DAY: i32 = 86_400;
const WEEK: i32 = 7 * DAY;
/// How far ahead `in ...` may reach.
const MAX_DAYS: i64 = 36_500;

fn pattern(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a valid pattern")
}

static INTERVAL: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^(?:every\s+(\d+)\s+(minute|hour|day|week)s?|(hourly|daily|weekly))$"));
static AT_TIME: LazyLock<Regex> = LazyLock::new(|| {
    let weekdays = "monday|tuesday|wednesday|thursday|friday|saturday|sunday";
    pattern(&format!(r"(?:daily|everyday|every\s+({weekdays}))\s+at\s+(.+)"))
});
static CLOCK: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^(\d{1,2})(?:[:.](\d{2})(?::\d{2})?)?\s*(?:([ap])\.?m\.?)?$"));

/// The first run and the seconds between runs (`None`: it runs once).
///
/// Understands `every 5 minutes` (hours, days, weeks), `hourly`, `daily`, `weekly`, `daily at 9am`, `every Monday at
/// 14:00`, and one-off times: `in 2 hours`, `at 5pm`, `tomorrow at 3pm`, `friday at noon`, `2026-12-25 09:00`.
pub(crate) fn parse(
    description: &str,
    zone: Zone,
    now: DateTime<Utc>,
) -> Result<(DateTime<FixedOffset>, Option<i32>), String> {
    let text = description.trim().to_lowercase();
    if let Some(seconds) = interval(&text) {
        let minute = now - TimeDelta::nanoseconds(now.nanosecond().into()) - TimeDelta::seconds(now.second().into());
        return Ok((zone.at(minute + TimeDelta::minutes(1)), Some(seconds)));
    }
    if let Some((weekday, time)) = at_time(&text) {
        let today = zone.at(now).date_naive();
        let (first, step) = match weekday {
            Some(day) => (today + Days::new(days_until(day, today)), WEEK),
            None => (today, DAY),
        };
        let mut run = zone.local(first.and_time(time));
        if run <= now {
            run = zone.local(first.and_time(time) + TimeDelta::seconds(step.into()));
        }
        return Ok((run, Some(step)));
    }
    let run = once(&text, zone, now).ok_or_else(|| {
        format!(
            "Could not parse schedule description: '{description}'. Try formats like 'every 5 minutes', 'daily at 9am', \
             'every Monday at 2pm', 'hourly', 'in 10 minutes', or 'tomorrow at 3pm'"
        )
    })?;
    if run <= now {
        return Err(format!("'{description}' is in the past"));
    }
    Ok((run, None))
}

/// The weekday, if any, and the time of `daily at 9am` and `every monday at 14:00`.
fn at_time(text: &str) -> Option<(Option<Weekday>, NaiveTime)> {
    let parts = AT_TIME.captures(text)?;
    Some((parts.get(1).and_then(|day| day.as_str().parse().ok()), clock(&parts[2])?))
}

/// The seconds of `every 5 minutes`, `hourly` and the like.
fn interval(text: &str) -> Option<i32> {
    let parts = INTERVAL.captures(text)?;
    let (count, unit) = match parts.get(1) {
        Some(count) => (count.as_str().parse::<i32>().ok().filter(|n| *n > 0)?, &parts[2]),
        None => (1, &parts[3]),
    };
    count.checked_mul(match unit {
        "minute" => 60,
        "hour" | "hourly" => 3600,
        "day" | "daily" => DAY,
        _ => WEEK,
    })
}

/// A time of day: `9am`, `9:30 pm`, `17:00`, `9`, `noon`, `midnight`.
fn clock(text: &str) -> Option<NaiveTime> {
    let text = text.trim();
    if text == "noon" || text == "midnight" {
        return NaiveTime::from_hms_opt(if text == "noon" { 12 } else { 0 }, 0, 0);
    }
    let parts = CLOCK.captures(text)?;
    let hour: u32 = parts[1].parse().ok()?;
    let minute = parts.get(2).map_or(Some(0), |m| m.as_str().parse().ok())?;
    let hour = match parts.get(3).map(|m| m.as_str()) {
        None => hour,
        Some(_) if !(1..=12).contains(&hour) => return None,
        Some("a") => hour % 12,
        Some(_) => hour % 12 + 12,
    };
    NaiveTime::from_hms_opt(hour, minute, 0)
}

/// Days from `today` to the next such weekday, 0 when it is today.
fn days_until(day: Weekday, today: NaiveDate) -> u64 {
    day.days_since(today.weekday()).into()
}

/// The moment a one-off description names.
fn once(text: &str, zone: Zone, now: DateTime<Utc>) -> Option<DateTime<FixedOffset>> {
    if let Some(delay) = text.strip_prefix("in ") {
        return after(delay, zone, now);
    }
    if let Ok(moment) = DateTime::parse_from_rfc3339(text) {
        return Some(zone.at(moment.to_utc()));
    }
    // 2026-12-25t09:00 is a day and a time like any other.
    let text = match (text.get(..10), text.get(10..)) {
        (Some(date), Some(time)) if date.parse::<NaiveDate>().is_ok() => {
            format!("{date} {}", time.trim_start_matches('t'))
        }
        _ => text.to_string(),
    };
    let words: Vec<&str> = text.split_whitespace().filter(|word| !matches!(*word, "at" | "on" | "next")).collect();
    let local = zone.at(now).naive_local();
    let today = local.date();
    let day = |word: &str| match word {
        "today" => Some(today),
        "tomorrow" => Some(today + Days::new(1)),
        // The weekday it is today means the one a week from now.
        _ => match word.parse::<Weekday>() {
            Ok(day) => Some(today + Days::new((days_until(day, today) + 6) % 7 + 1)),
            Err(_) => word.parse().ok().filter(|date: &NaiveDate| (1970..=9999).contains(&date.year())),
        },
    };
    let (date, time) = match words.as_slice() {
        [first, rest @ ..] if day(first).is_some() => (day(first), rest),
        [rest @ .., last] if day(last).is_some() => (day(last), rest),
        rest => (None, rest),
    };
    let time = match (time, words.first()) {
        ([], Some(&"tomorrow")) => local.time(),
        ([], Some(&"today") | None) => return None,
        ([], _) => NaiveTime::MIN,
        (time, _) => clock(&time.join(" "))?,
    };
    let run = zone.local(date.unwrap_or(today).and_time(time));
    // `at 9am` when it is later than that means tomorrow; a date that has passed does not.
    let flexible = date.is_none() || words.contains(&"today");
    Some(if run <= now && flexible { zone.local((today + Days::new(1)).and_time(time)) } else { run })
}

/// `5 minutes`, `an hour`, `1 day and 2 hours` from now. Days and weeks keep the local time of day.
fn after(text: &str, zone: Zone, now: DateTime<Utc>) -> Option<DateTime<FixedOffset>> {
    let words: Vec<&str> = text.split_whitespace().filter(|word| *word != "and").collect();
    let (mut days, mut seconds) = (0i64, 0i64);
    for pair in words.chunks(2) {
        let [count, unit] = pair else { return None };
        let count = if matches!(*count, "a" | "an") { 1 } else { i64::from(count.parse::<u32>().ok()?) };
        match unit.strip_suffix('s').unwrap_or(unit) {
            "second" | "sec" => seconds += count,
            "minute" | "min" => seconds += count * 60,
            "hour" | "hr" => seconds += count * 3600,
            "day" => days += count,
            "week" => days += count * 7,
            _ => return None,
        }
    }
    if days + seconds == 0 || days + seconds / i64::from(DAY) > MAX_DAYS {
        return None;
    }
    let local = zone.at(now).naive_local() + TimeDelta::days(days);
    let start = if days > 0 { zone.local(local) } else { zone.at(now) };
    Some(zone.at(start.to_utc() + TimeDelta::seconds(seconds)))
}

/// The first occurrence after `now` of a schedule that was due at `due_at`.
///
/// Occurrences are counted from `due_at`, so a late poll does not push later runs back, and those missed while no
/// worker ran are skipped. Whole days are stepped in the schedule's timezone: `daily at 9am` stays at 9:00 local time
/// when the clocks change, and a time the change skipped (2:30) is back the day after.
pub(crate) fn next_run(
    description: &str,
    due_at: DateTime<Utc>,
    recurrence_seconds: i32,
    zone: Zone,
    now: DateTime<Utc>,
) -> Result<DateTime<Utc>, String> {
    if recurrence_seconds <= 0 {
        return Err(format!("recurrence_seconds must be positive, got {recurrence_seconds}"));
    }
    let step = i64::from(recurrence_seconds);
    let whole_days = recurrence_seconds % DAY == 0;
    let mut due_local = zone.at(due_at).naive_local();
    if let Some((_, time)) = at_time(&description.trim().to_lowercase()) {
        due_local = due_local.date().and_time(time);
    }
    let occurrence = |count: i64| {
        let later = TimeDelta::seconds(count * step);
        if whole_days { zone.local(due_local + later).to_utc() } else { due_at + later }
    };
    // A day can be an hour longer or shorter than `step`: start one occurrence early and walk forward.
    let mut count = ((now - due_at).num_seconds() / step - 1).max(1);
    while occurrence(count) <= now {
        count += 1;
    }
    Ok(occurrence(count))
}

#[cfg(test)]
mod tests {
    use super::{next_run, parse};
    use chrono::{DateTime, TimeDelta, Utc};
    use knik_core::timezone::Zone;

    fn utc(text: &str) -> DateTime<Utc> {
        format!("{text}Z").parse().unwrap()
    }

    /// The first run at 10:30:15 UTC on Wednesday 6 May 2026, and the recurrence.
    fn first(description: &str, zone: &str) -> Result<(String, Option<i32>), String> {
        let parsed = parse(description, Zone::parse(zone).unwrap(), utc("2026-05-06T10:30:15"));
        parsed.map(|(run, seconds)| (run.to_rfc3339(), seconds))
    }

    #[test]
    fn first_runs() {
        let day = Some(86_400);
        let week = Some(604_800);
        let cases = [
            ("every 5 minutes", "2026-05-06T10:31:00+00:00", Some(300)),
            (" Every 1 HOUR ", "2026-05-06T10:31:00+00:00", Some(3600)),
            ("every 3 days", "2026-05-06T10:31:00+00:00", Some(259_200)),
            ("every 2 weeks", "2026-05-06T10:31:00+00:00", Some(1_209_600)),
            ("hourly", "2026-05-06T10:31:00+00:00", Some(3600)),
            ("weekly", "2026-05-06T10:31:00+00:00", week),
            ("daily at 9am", "2026-05-07T09:00:00+00:00", day),
            ("daily at 9:15 PM", "2026-05-06T21:15:00+00:00", day),
            ("daily at 9", "2026-05-07T09:00:00+00:00", day),
            ("daily at 12am", "2026-05-07T00:00:00+00:00", day),
            ("everyday at 18:30", "2026-05-06T18:30:00+00:00", day),
            ("run daily at noon", "2026-05-06T12:00:00+00:00", day),
            ("every Monday at 2pm", "2026-05-11T14:00:00+00:00", week),
            ("every wednesday at 14:00", "2026-05-06T14:00:00+00:00", week),
            ("every wednesday at 9am", "2026-05-13T09:00:00+00:00", week),
            ("in 10 minutes", "2026-05-06T10:40:15+00:00", None),
            ("in an hour and 30 minutes", "2026-05-06T12:00:15+00:00", None),
            ("in 2 weeks", "2026-05-20T10:30:15+00:00", None),
            ("at 5pm", "2026-05-06T17:00:00+00:00", None),
            ("9 a.m.", "2026-05-07T09:00:00+00:00", None),
            ("today at 9am", "2026-05-07T09:00:00+00:00", None),
            ("tomorrow at 3pm", "2026-05-07T15:00:00+00:00", None),
            ("3 pm tomorrow", "2026-05-07T15:00:00+00:00", None),
            ("tomorrow", "2026-05-07T10:30:15+00:00", None),
            ("next friday at 5pm", "2026-05-08T17:00:00+00:00", None),
            ("on Wednesday at 5pm", "2026-05-13T17:00:00+00:00", None),
            ("monday", "2026-05-11T00:00:00+00:00", None),
            ("2026-12-25 at 9am", "2026-12-25T09:00:00+00:00", None),
            ("2026-12-25T09:00", "2026-12-25T09:00:00+00:00", None),
            ("2026-12-25T09:00:00+02:00", "2026-12-25T07:00:00+00:00", None),
            ("2026-12-25", "2026-12-25T00:00:00+00:00", None),
        ];
        for (description, run, seconds) in cases {
            assert_eq!(first(description, "UTC"), Ok((run.to_string(), seconds)), "{description}");
        }
        // It is 06:30 in New York and 16:00 in India.
        assert_eq!(first("daily at 9am", "America/New_York").unwrap().0, "2026-05-06T09:00:00-04:00");
        assert_eq!(first("daily at 9am", "GMT+5:30").unwrap().0, "2026-05-07T09:00:00+05:30");
    }

    #[test]
    fn what_is_not_understood_is_refused() {
        for description in [
            "",
            "whenever you like",
            "every day at 9am",
            "every weekday at 9am",
            "every monday",
            "every 30 seconds",
            "every 0 minutes",
            "every 99999999999 weeks",
            "every 9999 weeks",
            "daily at 25:00",
            "daily at 13pm",
            "daily at 9am and 5pm",
            "in 0 minutes",
            "in 5",
            "in 4000000000 weeks",
            "in 5 moons",
            "now",
            "today",
            "at",
            "é",
            "2026-13-45",
            "+262142-12-31",
            "every 5 minutes for a day",
        ] {
            let error = first(description, "UTC").unwrap_err();
            assert!(
                error.starts_with(&format!("Could not parse schedule description: '{description}'. Try")),
                "{error}"
            );
        }
        assert_eq!(first("2020-01-01 09:00", "UTC"), Err("'2020-01-01 09:00' is in the past".into()));
    }

    #[test]
    fn first_runs_across_clock_changes() {
        let zone = Zone::parse("America/New_York").unwrap();
        let run = |description, now| parse(description, zone, utc(now)).unwrap().0.to_rfc3339();
        // Noon on 7 March; the clocks go forward that night.
        assert_eq!(run("tomorrow at 9am", "2026-03-07T17:00:00"), "2026-03-08T09:00:00-04:00");
        assert_eq!(run("in 1 day", "2026-03-07T17:00:00"), "2026-03-08T12:00:00-04:00");
        assert_eq!(run("in 24 hours", "2026-03-07T17:00:00"), "2026-03-08T13:00:00-04:00");
        // 02:30 does not exist that night.
        assert_eq!(run("daily at 2:30", "2026-03-07T17:00:00"), "2026-03-08T03:30:00-04:00");
    }

    #[test]
    fn next_runs_count_from_the_due_time_and_skip_what_was_missed() {
        let next = |due, seconds, now| next_run("", utc(due), seconds, Zone::UTC, utc(now)).unwrap();
        assert_eq!(next("2026-05-01T10:00:00", 300, "2026-05-01T10:00:07"), utc("2026-05-01T10:05:00"));
        assert_eq!(next("2026-05-01T10:00:00", 300, "2026-05-01T13:02:00"), utc("2026-05-01T13:05:00"));
        assert_eq!(next("2026-05-01T10:00:00", 300, "2026-05-01T10:10:00"), utc("2026-05-01T10:15:00"));
        assert!(
            next_run("", utc("2026-05-01T10:00:00"), 0, Zone::UTC, Utc::now())
                .unwrap_err()
                .contains("must be positive")
        );
    }

    #[test]
    fn next_runs_keep_the_local_time_across_clock_changes() {
        let next =
            |due, seconds, zone, now| next_run("", utc(due), seconds, Zone::parse(zone).unwrap(), utc(now)).unwrap();
        let new_york = "America/New_York";
        let due = "2026-03-07T14:00:00";
        assert_eq!(next(due, 86_400, new_york, due), utc("2026-03-08T13:00:00"));
        assert_eq!(next("2026-10-31T13:00:00", 86_400, new_york, "2026-11-01T13:30:00"), utc("2026-11-01T14:00:00"));
        let due = "2026-03-23T13:00:00";
        assert_eq!(next(due, 604_800, "Europe/Berlin", due), utc("2026-03-30T12:00:00"));
        // Shorter intervals are exact.
        let due = "2026-03-08T05:00:00";
        assert_eq!(next(due, 21_600, new_york, due), utc("2026-03-08T11:00:00"));
        assert_eq!(next("2026-05-01T03:30:00", 86_400, "GMT+5:30", "2026-05-01T03:30:00"), utc("2026-05-02T03:30:00"));
        // Months later, across both changes.
        let much_later = utc("2026-03-07T14:00:00") + TimeDelta::days(300);
        let new_york = Zone::parse(new_york).unwrap();
        let next = next_run("", utc("2026-03-07T14:00:00"), 86_400, new_york, much_later).unwrap();
        assert_eq!(next, much_later + TimeDelta::days(1));
        // 02:30 did not exist on 8 March, so that run was at 03:30; the next is at 02:30 again.
        let due = utc("2026-03-08T07:30:00");
        assert_eq!(next_run("Daily at 2:30", due, 86_400, new_york, due).unwrap(), utc("2026-03-09T06:30:00"));
    }
}
