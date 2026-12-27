//! Timezones named by IANA (`America/New_York`) or as an offset from GMT/UTC (`GMT+5:30`, `UTC-5`).

use std::sync::LazyLock;

use chrono::{DateTime, Duration, FixedOffset, LocalResult, NaiveDateTime, Offset, TimeZone, Utc};
use regex::Regex;

static OFFSET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:GMT|UTC)([+-])(\d{1,2})(?::(\d{2}))?$").expect("a valid pattern"));

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Zone {
    Named(chrono_tz::Tz),
    Offset(FixedOffset),
}

impl Zone {
    pub const UTC: Zone = Zone::Named(chrono_tz::Tz::UTC);

    /// The zone `name` stands for (UTC when empty), or a message saying why there is none.
    pub fn parse(name: &str) -> Result<Zone, String> {
        if name.is_empty() {
            return Ok(Zone::UTC);
        }
        if let Ok(tz) = name.parse() {
            return Ok(Zone::Named(tz));
        }
        let Some(parts) = OFFSET.captures(name) else {
            return Err(format!(
                "Invalid timezone: '{name}'. Use IANA format (e.g., 'America/New_York', 'Asia/Kolkata') \
                 or GMT/UTC offset (e.g., 'GMT+5:30', 'UTC-5')"
            ));
        };
        let number = |i| parts.get(i).map_or(0, |m| m.as_str().parse::<i32>().unwrap_or(0));
        let (hours, minutes) = (number(2), number(3));
        let invalid = |reason: String| format!("Invalid timezone offset format '{name}': {reason}");
        if hours > 14 {
            return Err(invalid(format!("Invalid hour offset: {hours}. Must be between 0 and 14.")));
        }
        if minutes > 59 {
            return Err(invalid(format!("Invalid minute offset: {minutes}. Must be between 0 and 59.")));
        }
        let seconds = (hours * 60 + minutes) * 60 * if &parts[1] == "-" { -1 } else { 1 };
        FixedOffset::east_opt(seconds).map(Zone::Offset).ok_or_else(|| invalid("out of range".into()))
    }

    pub fn now(self) -> DateTime<FixedOffset> {
        self.at(Utc::now())
    }

    /// The moment as shown on this zone's clocks.
    pub fn at(self, moment: DateTime<Utc>) -> DateTime<FixedOffset> {
        match self {
            Zone::Named(tz) => moment.with_timezone(&tz).fixed_offset(),
            Zone::Offset(offset) => moment.with_timezone(&offset),
        }
    }

    /// The moment this zone's clocks show `local`. When they show it twice (clocks went back) it is the first one;
    /// when they skip it (clocks went forward) it is read with the offset from before the change.
    pub fn local(self, local: NaiveDateTime) -> DateTime<FixedOffset> {
        let tz = match self {
            Zone::Offset(offset) => return offset.from_local_datetime(&local).unwrap(),
            Zone::Named(tz) => tz,
        };
        match tz.from_local_datetime(&local) {
            LocalResult::Single(moment) | LocalResult::Ambiguous(moment, _) => moment.fixed_offset(),
            LocalResult::None => {
                let before = tz.offset_from_utc_datetime(&(local - Duration::days(1))).fix();
                let moment = (local - before).and_utc();
                moment.with_timezone(&tz).fixed_offset()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Zone;
    use chrono::NaiveDate;

    #[test]
    fn parses_names_and_offsets() {
        assert_eq!(Zone::parse(""), Ok(Zone::UTC));
        assert!(matches!(Zone::parse("Asia/Kolkata"), Ok(Zone::Named(_))));
        let local = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap().and_hms_opt(12, 0, 0).unwrap();
        assert_eq!(Zone::parse("gmt+5:30").unwrap().local(local).to_rfc3339(), "2026-01-01T12:00:00+05:30");
        assert_eq!(Zone::parse("UTC-5").unwrap().local(local).to_rfc3339(), "2026-01-01T12:00:00-05:00");
        assert!(Zone::parse("UTC+15").unwrap_err().contains("Invalid hour offset: 15"));
        assert!(Zone::parse("Mars/Base").unwrap_err().starts_with("Invalid timezone: 'Mars/Base'."));
    }

    #[test]
    fn local_times_at_clock_changes() {
        let zone = Zone::parse("America/New_York").unwrap();
        let at = |m, d, h| NaiveDate::from_ymd_opt(2026, m, d).unwrap().and_hms_opt(h, 30, 0).unwrap();
        // Skipped: 02:30 on 8 March reads as 03:30 EDT. Repeated: 01:30 on 1 November is the first, EDT one.
        assert_eq!(zone.local(at(3, 8, 2)).to_rfc3339(), "2026-03-08T03:30:00-04:00");
        assert_eq!(zone.local(at(11, 1, 1)).to_rfc3339(), "2026-11-01T01:30:00-04:00");
    }
}
