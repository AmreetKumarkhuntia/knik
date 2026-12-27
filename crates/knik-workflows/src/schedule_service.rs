//! Every change to a schedule goes through here.

use chrono::{DateTime, FixedOffset, SecondsFormat, TimeZone, Utc};
use knik_core::db::Schedule;
use knik_core::db::schedules::{self, NewSchedule};
use knik_core::timezone::Zone;
use serde_json::{Map, Value, json};

use crate::{WorkflowError, schedule_parser};

/// `{"success", "schedule_id", "next_run_at", "recurrence_seconds", "message"}`.
pub async fn create(workflow_id: &str, description: &str, timezone: &str) -> Result<Value, WorkflowError> {
    if workflow_id.is_empty() {
        return Err(invalid("target_workflow_id is required"));
    }
    if description.is_empty() {
        return Err(invalid("schedule_description is required"));
    }
    let zone = Zone::parse(timezone).map_err(invalid)?;
    let (first_run, recurrence_seconds) =
        schedule_parser::parse(description, zone, Utc::now()).map_err(|e| WorkflowError::Invalid {
            message: format!("Invalid schedule description: {e}"),
            extra: Map::from_iter([(
                "hint".to_string(),
                "Try formats like 'every 5 minutes', 'daily at 9am', 'every Monday at 2pm', or 'hourly'".into(),
            )]),
        })?;
    let next_run_at = iso_format(first_run);
    let recurrence = recurrence_seconds.map_or("none".to_string(), |seconds| format!("{seconds}s"));
    tracing::info!("Schedule parsed: first_run={next_run_at}, recurrence={recurrence}, tz={timezone}");

    let id = schedules::create(NewSchedule {
        target_workflow_id: workflow_id,
        timezone,
        schedule_description: description,
        next_run_at: first_run.to_utc(),
        recurrence_seconds,
    })
    .await?;
    tracing::info!("Schedule created: id={id}");
    let shown = format!("{} {}", first_run.format("%Y-%m-%d %H:%M:%S"), zone_name(zone, first_run));
    Ok(json!({
        "success": true,
        "schedule_id": id,
        "next_run_at": next_run_at,
        "recurrence_seconds": recurrence_seconds,
        "message": format!("Schedule created successfully. Next run at {shown}"),
    }))
}

fn invalid(message: impl Into<String>) -> WorkflowError {
    WorkflowError::Invalid { message: message.into(), extra: Map::new() }
}

/// `2026-10-14T09:00:00-04:00`, with microseconds only when there are any.
fn iso_format(moment: DateTime<FixedOffset>) -> String {
    let format = if moment.timestamp_subsec_micros() == 0 { SecondsFormat::Secs } else { SecondsFormat::Micros };
    moment.to_rfc3339_opts(format, false)
}

/// `EDT` for a named zone at that moment, `UTC+05:30` for an offset.
fn zone_name(zone: Zone, moment: DateTime<FixedOffset>) -> String {
    match zone {
        Zone::Named(tz) => tz.from_utc_datetime(&moment.naive_utc()).format("%Z").to_string(),
        Zone::Offset(offset) if offset.local_minus_utc() == 0 => "UTC".into(),
        Zone::Offset(offset) => format!("UTC{offset}"),
    }
}

pub async fn list(enabled_only: bool) -> Result<Vec<Schedule>, WorkflowError> {
    Ok(schedules::list(enabled_only).await?)
}

/// `{"success", "schedule_id", "message"}`.
pub async fn delete(schedule_id: i32) -> Result<Value, WorkflowError> {
    schedules::delete(schedule_id).await?;
    tracing::info!("Schedule {schedule_id} deleted");
    Ok(json!({"success": true, "schedule_id": schedule_id, "message": "Schedule removed"}))
}

/// The updated schedule, or `None` when there is none with this id.
pub async fn toggle(schedule_id: i32, enabled: bool) -> Result<Option<Schedule>, WorkflowError> {
    Ok(schedules::toggle(schedule_id, enabled).await?)
}

#[cfg(test)]
mod tests {
    use super::{create, iso_format, zone_name};
    use chrono::{TimeDelta, TimeZone, Utc};
    use knik_core::timezone::Zone;
    use serde_json::json;

    #[test]
    fn times_are_shown_as_python_showed_them() {
        let moment = Utc.with_ymd_and_hms(2026, 10, 14, 13, 0, 0).unwrap();
        let shown = |name| {
            let zone = Zone::parse(name).unwrap();
            (iso_format(zone.at(moment)), zone_name(zone, zone.at(moment)))
        };
        assert_eq!(shown("America/New_York"), ("2026-10-14T09:00:00-04:00".into(), "EDT".into()));
        assert_eq!(shown("GMT+5:30"), ("2026-10-14T18:30:00+05:30".into(), "UTC+05:30".into()));
        assert_eq!(shown("UTC"), ("2026-10-14T13:00:00+00:00".into(), "UTC".into()));
        assert_eq!(shown("UTC+0").1, "UTC");
        let precise = Zone::UTC.at(moment + TimeDelta::nanoseconds(123_456_789));
        assert_eq!(iso_format(precise), "2026-10-14T13:00:00.123456+00:00");
    }

    #[tokio::test]
    async fn bad_input_is_refused_before_the_database_is_asked() {
        let error = async |id, description, zone| create(id, description, zone).await.unwrap_err().to_value();
        assert_eq!(error("", "hourly", "UTC").await, json!({"error": "target_workflow_id is required"}));
        assert_eq!(error("w", "", "UTC").await, json!({"error": "schedule_description is required"}));
        assert!(
            error("w", "hourly", "Mars/Olympus").await["error"].as_str().unwrap().starts_with("Invalid timezone: ")
        );
        let unclear = error("w", "whenever you like", "UTC").await;
        assert!(unclear["error"].as_str().unwrap().starts_with("Invalid schedule description: Could not parse"));
        assert!(unclear["hint"].as_str().unwrap().starts_with("Try formats like"));
    }
}
