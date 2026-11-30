//! Typed schedule evaluation (`chrono` + `chrono-tz`), the `app_launch`
//! calendar-day check, and the canonical trigger descriptions.
use super::types::{
    Cadence, EventTriggerSpec, OnceSpec, ScheduleEnding, ScheduleSpec, TriggerSpec,
    MAX_SCHEDULE_INTERVAL,
};
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Datelike, Duration, LocalResult, NaiveDate, NaiveDateTime, TimeZone};
use chrono_tz::Tz;

/// The machine's current zone, or UTC when it cannot be read or named: a
/// container with no `/etc/localtime` (stock Ubuntu images), or one that
/// copies the zone file instead of linking it (Alpine). Floating schedules
/// must still fire there, at UTC wall-clock times, rather than failing every
/// sweep.
pub fn system_tz() -> Tz {
    static WARNED: std::sync::Once = std::sync::Once::new();
    let read = iana_time_zone::get_timezone().map_err(|error| error.to_string());
    match read.and_then(|name| {
        name.parse::<Tz>()
            .map_err(|_| format!("unknown zone `{name}`"))
    }) {
        Ok(tz) => tz,
        Err(reason) => {
            WARNED.call_once(|| {
                tracing::warn!("System timezone unavailable ({reason}); routines use UTC");
            });
            chrono_tz::UTC
        }
    }
}

/// The explicit IANA zone, or the machine's current zone for floating triggers.
pub fn resolve_tz(explicit: Option<&str>) -> Result<Tz> {
    let Some(name) = explicit else {
        return Ok(system_tz());
    };
    name.parse::<Tz>().map_err(|_| {
        anyhow::anyhow!(
            "Unknown timezone `{name}`. Pass an IANA timezone name such as `\"UTC\"`, `\"America/New_York\"`, `\"Europe/London\"`, or `\"Africa/Lagos\"`, or omit `timezone` to use the device's local zone."
        )
    })
}

const RECURRING_EXAMPLE: &str = r#"Example: `{"kind":"recurring","spec":{"frequency":"weekly","weekdays":["MO","TU","WE","TH","FR"],"time":"09:00"}}`."#;

/// Rejects schedule values that deserialize but cannot be evaluated.
pub fn validate(spec: &TriggerSpec) -> Result<()> {
    let TriggerSpec::Recurring(schedule) = spec else {
        return Ok(());
    };
    anyhow::ensure!(
        (1..=MAX_SCHEDULE_INTERVAL).contains(&schedule.interval),
        "Schedule interval ({}) must be between 1 and {MAX_SCHEDULE_INTERVAL}. {RECURRING_EXAMPLE}",
        schedule.interval
    );
    match &schedule.cadence {
        Cadence::Daily => {}
        Cadence::Weekly { weekdays } => anyhow::ensure!(
            !weekdays.is_empty(),
            "A weekly schedule needs at least one weekday. {RECURRING_EXAMPLE}"
        ),
        Cadence::Monthly { month_day } => anyhow::ensure!(
            (1..=31).contains(month_day),
            "Monthly `monthDay` ({month_day}) must be between 1 and 31. Example: `\"monthDay\": 1`."
        ),
    }
    if let ScheduleEnding::AfterCount { end_count } = schedule.ending {
        anyhow::ensure!(
            end_count >= 1,
            "Ending after a count needs at least 1 run. Example: `\"ending\": \"after_count\", \"endCount\": 5`."
        );
    }
    Ok(())
}

/// Converts a local wall-clock datetime into an instant:
/// - Spring-forward gap: first valid instant after the gap.
/// - Autumn overlap: earliest instant (fires once).
pub(super) fn resolve_local_dst(tz: Tz, naive: NaiveDateTime) -> Result<DateTime<Tz>> {
    let mut probe = naive;
    // Real-world gaps are at most two hours.
    for _ in 0..=180 {
        match tz.from_local_datetime(&probe) {
            LocalResult::Single(dt) | LocalResult::Ambiguous(dt, _) => return Ok(dt),
            LocalResult::None => probe += Duration::minutes(1),
        }
    }
    bail!("{naive} does not exist in {tz}")
}

fn local_ms(tz: Tz, date: NaiveDate, time: chrono::NaiveTime) -> Result<i64> {
    Ok(resolve_local_dst(tz, date.and_time(time))?.timestamp_millis())
}

fn local_date(tz: Tz, ms: i64) -> Result<NaiveDate> {
    Ok(DateTime::from_timestamp_millis(ms)
        .context("timestamp out of range")?
        .with_timezone(&tz)
        .date_naive())
}

fn end_of_local_date_ms(tz: Tz, date: NaiveDate) -> Result<i64> {
    let next_midnight = date.succ_opt().context("date out of range")?;
    Ok(local_ms(tz, next_midnight, chrono::NaiveTime::MIN)? - 1)
}

fn add_months_clamped(anchor: NaiveDate, add: u32, target_day: u32) -> NaiveDate {
    let zero_based = anchor.year() * 12 + anchor.month0() as i32 + add as i32;
    let (year, month) = (
        zero_based.div_euclid(12),
        zero_based.rem_euclid(12) as u32 + 1,
    );
    (1..=target_day)
        .rev()
        .find_map(|day| NaiveDate::from_ymd_opt(year, month, day))
        .expect("every month has a first day")
}

fn monday_of(date: NaiveDate) -> NaiveDate {
    date - Duration::days(date.weekday().num_days_from_monday() as i64)
}

/// The first occurrence of `schedule` strictly after `after_ms`, or `None`
/// once the schedule has ended.
fn next_recurring(
    schedule: &ScheduleSpec,
    tz: Tz,
    after_ms: i64,
    fired_count: i64,
) -> Result<Option<i64>> {
    let until_ms = match schedule.ending {
        ScheduleEnding::Never => None,
        ScheduleEnding::OnDate { end_date } => Some(end_of_local_date_ms(tz, end_date)?),
        ScheduleEnding::AfterCount { end_count } => {
            if fired_count >= i64::from(end_count) {
                return Ok(None);
            }
            None
        }
    };
    let time = schedule.time;
    let interval = i64::from(schedule.interval);
    let anchor = schedule.date;
    let after_date = local_date(tz, after_ms)?.max(anchor);

    let candidate = match &schedule.cadence {
        Cadence::Daily => {
            let steps = (after_date - anchor).num_days() / interval;
            let mut day = anchor + Duration::days(steps * interval);
            loop {
                let ts = local_ms(tz, day, time)?;
                if ts > after_ms {
                    break ts;
                }
                day += Duration::days(interval);
            }
        }
        Cadence::Weekly { weekdays } => {
            let mut days = weekdays.clone();
            days.sort();
            days.dedup();
            let anchor_monday = monday_of(anchor);
            let weeks = (monday_of(after_date) - anchor_monday).num_weeks();
            let mut week = anchor_monday + Duration::weeks(weeks / interval * interval);
            'weeks: loop {
                for code in &days {
                    let day = week + Duration::days(code.to_chrono().num_days_from_monday() as i64);
                    if day < anchor {
                        continue;
                    }
                    let ts = local_ms(tz, day, time)?;
                    if ts > after_ms {
                        break 'weeks ts;
                    }
                }
                week += Duration::weeks(interval);
            }
        }
        Cadence::Monthly { month_day } => {
            let months = (after_date.year() - anchor.year()) * 12 + after_date.month() as i32
                - anchor.month() as i32;
            let interval = schedule.interval;
            let mut step = months as u32 / interval * interval;
            loop {
                let ts = local_ms(tz, add_months_clamped(anchor, step, *month_day), time)?;
                if ts > after_ms {
                    break ts;
                }
                step += interval;
            }
        }
    };
    Ok(until_ms.map_or(Some(candidate), |until| {
        (candidate <= until).then_some(candidate)
    }))
}

fn once_ms(spec: &OnceSpec, tz: Tz) -> Result<i64> {
    local_ms(tz, spec.date, spec.time)
}

/// The next fire instant (Unix ms) strictly after `after_ms`, or `None` when
/// the trigger has no further schedule.
pub fn next_fire_at(
    spec: &TriggerSpec,
    tz: Tz,
    after_ms: i64,
    fired_count: i64,
) -> Result<Option<i64>> {
    match spec {
        TriggerSpec::At(once) if fired_count == 0 => once_ms(once, tz).map(Some),
        TriggerSpec::At(_) => Ok(None),
        TriggerSpec::Recurring(schedule) => next_recurring(schedule, tz, after_ms, fired_count),
        TriggerSpec::AppLaunch | TriggerSpec::Event(_) => Ok(None),
    }
}

/// The occurrences of a due schedule trigger up through `now_ms`. They fire
/// once, as the newest of them (§4.1).
#[derive(Debug, PartialEq, Eq)]
pub struct DueBatch {
    /// The newest due occurrence.
    pub latest: i64,
    /// Occurrences consumed from the schedule, `latest` included.
    pub consumed: i64,
    /// Next fire instant after `now_ms`, or `None` once the schedule ended.
    pub next_fire_at: Option<i64>,
}

/// Walks a recurring trigger from its due `due_at` up to `now_ms`.
pub fn evaluate_recurring_due(
    schedule: &ScheduleSpec,
    tz: Tz,
    due_at: i64,
    fired_count: i64,
    now_ms: i64,
) -> Result<DueBatch> {
    let mut latest = due_at;
    let mut consumed = 1;
    let mut next = next_recurring(schedule, tz, latest, fired_count + consumed)?;
    while let Some(ts) = next.filter(|ts| *ts <= now_ms) {
        latest = ts;
        consumed += 1;
        next = next_recurring(schedule, tz, ts, fired_count + consumed)?;
    }
    Ok(DueBatch {
        latest,
        consumed,
        next_fire_at: next,
    })
}

/// Whether an `app_launch` trigger fires at `now_ms`: once per local calendar day.
pub fn should_fire_app_launch(last_fired_at_ms: Option<i64>, now_ms: i64, tz: Tz) -> Result<bool> {
    let Some(last_ms) = last_fired_at_ms else {
        return Ok(true);
    };
    Ok(local_date(tz, now_ms)? > local_date(tz, last_ms)?)
}

fn format_ordinal(day: u32) -> String {
    let suffix = match (day % 10, day % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{day}{suffix}")
}

fn format_short_date(date: NaiveDate) -> String {
    date.format("%b %-d").to_string()
}

fn format_weekdays(days: &[super::types::WeekdayCode]) -> String {
    use super::types::WeekdayCode::{SA, SU};
    let mut ordered = days.to_vec();
    ordered.sort();
    ordered.dedup();
    let weekend = ordered.contains(&SA) || ordered.contains(&SU);
    match ordered.len() {
        7 => return "day".into(),
        5 if !weekend => return "weekday".into(),
        2 if ordered.contains(&SA) && ordered.contains(&SU) => return "weekend".into(),
        _ => {}
    }
    let names: Vec<&str> = ordered.iter().map(|d| d.full_name()).collect();
    match names.as_slice() {
        [only] => (*only).into(),
        [a, b] => format!("{a} and {b}"),
        [head @ .., last] => format!("{}, and {last}", head.join(", ")),
        [] => unreachable!("weekly schedules are validated non-empty"),
    }
}

fn describe_schedule(spec: &ScheduleSpec) -> String {
    let interval = spec.interval;
    let time = spec.time.format("%H:%M");
    let base = match &spec.cadence {
        Cadence::Daily if interval == 1 => format!("Every day at {time}"),
        Cadence::Daily => format!("Every {interval} days at {time}"),
        Cadence::Weekly { weekdays } if interval == 1 => {
            format!("Every {} at {time}", format_weekdays(weekdays))
        }
        Cadence::Weekly { weekdays } => {
            format!(
                "Every {interval} weeks on {} at {time}",
                format_weekdays(weekdays)
            )
        }
        Cadence::Monthly { month_day } if interval == 1 => {
            format!("Monthly on the {} at {time}", format_ordinal(*month_day))
        }
        Cadence::Monthly { month_day } => {
            format!(
                "Every {interval} months on the {} at {time}",
                format_ordinal(*month_day)
            )
        }
    };
    match spec.ending {
        ScheduleEnding::Never => base,
        ScheduleEnding::OnDate { end_date } => {
            format!("{base} until {}", format_short_date(end_date))
        }
        ScheduleEnding::AfterCount { end_count: 1 } => format!("{base} · 1 run"),
        ScheduleEnding::AfterCount { end_count } => format!("{base} · {end_count} runs"),
    }
}

fn describe_event_trigger(spec: &EventTriggerSpec) -> String {
    let filters: Vec<String> = spec
        .filters
        .iter()
        .map(|f| format!("{} {} {}", f.label, f.operator.label(), f.values.join(", ")))
        .collect();
    let base = format!("{} · {}", spec.plugin_name, spec.event_name);
    if filters.is_empty() {
        base
    } else {
        format!("{base} ({})", filters.join("; "))
    }
}

/// Canonical human-readable description of a trigger, shared by API
/// responses, wake messages, and the editor preview.
pub fn describe(spec: &TriggerSpec) -> String {
    match spec {
        TriggerSpec::At(once) => format!(
            "Once on {} at {}",
            format_short_date(once.date),
            once.time.format("%H:%M")
        ),
        TriggerSpec::Recurring(schedule) => describe_schedule(schedule),
        TriggerSpec::AppLaunch => "First launch of the day".into(),
        TriggerSpec::Event(event) => describe_event_trigger(event),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use serde_json::json;

    fn utc_ms(y: i32, m: u32, d: u32, h: u32, min: u32) -> i64 {
        Utc.with_ymd_and_hms(y, m, d, h, min, 0)
            .single()
            .unwrap()
            .timestamp_millis()
    }

    fn recurring(value: serde_json::Value) -> ScheduleSpec {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn monthly_day_31_clamps_to_shorter_months() {
        let spec = TriggerSpec::Recurring(recurring(json!({
            "frequency": "monthly", "interval": 1, "date": "2026-01-31",
            "time": "09:00", "monthDay": 31, "ending": "never"
        })));
        let utc = chrono_tz::UTC;
        let feb = next_fire_at(&spec, utc, utc_ms(2026, 1, 31, 9, 0), 1)
            .unwrap()
            .unwrap();
        assert_eq!(feb, utc_ms(2026, 2, 28, 9, 0));
        let mar = next_fire_at(&spec, utc, feb, 2).unwrap().unwrap();
        assert_eq!(mar, utc_ms(2026, 3, 31, 9, 0));
        let apr = next_fire_at(&spec, utc, mar, 3).unwrap().unwrap();
        assert_eq!(apr, utc_ms(2026, 4, 30, 9, 0));
    }

    #[test]
    fn weekly_interval_counts_from_the_anchor_week() {
        // Anchor Wed 2026-01-07; every 2 weeks on Monday and Wednesday.
        let spec = TriggerSpec::Recurring(recurring(json!({
            "frequency": "weekly", "interval": 2, "date": "2026-01-07",
            "time": "09:00", "weekdays": ["WE", "MO"], "ending": "never"
        })));
        let utc = chrono_tz::UTC;
        // The anchor week's Monday precedes the anchor, so the first run is the anchor itself.
        let first = next_fire_at(&spec, utc, utc_ms(2026, 1, 1, 0, 0), 0)
            .unwrap()
            .unwrap();
        assert_eq!(first, utc_ms(2026, 1, 7, 9, 0));
        // The off week (Jan 12-18) is skipped.
        let second = next_fire_at(&spec, utc, first, 1).unwrap().unwrap();
        assert_eq!(second, utc_ms(2026, 1, 19, 9, 0));
    }

    #[test]
    fn dst_spring_forward_and_autumn_overlap() {
        let ny = chrono_tz::America::New_York;
        let at = |d, h, m| {
            NaiveDate::from_ymd_opt(2026, 3, d)
                .unwrap()
                .and_hms_opt(h, m, 0)
                .unwrap()
        };
        // 2026-03-08 02:30 does not exist in New York; the gap resolves to 03:00.
        let spring = resolve_local_dst(ny, at(8, 2, 30)).unwrap();
        assert_eq!(spring.format("%H:%M").to_string(), "03:00");
        // 2026-11-01 01:30 occurs twice; the earliest (EDT) wins.
        let overlap = NaiveDate::from_ymd_opt(2026, 11, 1)
            .unwrap()
            .and_hms_opt(1, 30, 0)
            .unwrap();
        let autumn = resolve_local_dst(ny, overlap).unwrap();
        assert_eq!(autumn.to_rfc3339(), "2026-11-01T01:30:00-04:00");
    }

    #[test]
    fn catchup_fires_the_newest_occurrence_and_respects_count() {
        let daily = recurring(json!({
            "frequency": "daily", "interval": 1, "date": "2026-01-01",
            "time": "09:00", "ending": "never"
        }));
        let utc = chrono_tz::UTC;
        let first = utc_ms(2026, 1, 1, 9, 0);
        let missed =
            evaluate_recurring_due(&daily, utc, first, 0, utc_ms(2026, 1, 25, 10, 0)).unwrap();
        assert_eq!(missed.latest, utc_ms(2026, 1, 25, 9, 0));
        assert_eq!(missed.consumed, 25);
        assert_eq!(missed.next_fire_at, Some(utc_ms(2026, 1, 26, 9, 0)));

        let capped = recurring(json!({
            "frequency": "daily", "interval": 1, "date": "2026-01-01",
            "time": "09:00", "ending": "after_count", "endCount": 2
        }));
        let batch =
            evaluate_recurring_due(&capped, utc, first, 0, utc_ms(2026, 1, 5, 10, 0)).unwrap();
        assert_eq!(batch.latest, utc_ms(2026, 1, 2, 9, 0));
        assert_eq!(batch.consumed, 2);
        assert_eq!(batch.next_fire_at, None);
    }

    #[test]
    fn app_launch_fires_once_per_local_day_and_rollover_across_tz() {
        let ny = chrono_tz::America::New_York;
        let tokyo = chrono_tz::Asia::Tokyo;
        let morning_ny = utc_ms(2026, 5, 10, 14, 0);
        assert!(should_fire_app_launch(None, morning_ny, ny).unwrap());
        assert!(!should_fire_app_launch(Some(morning_ny), utc_ms(2026, 5, 10, 20, 0), ny).unwrap());
        // At 16:00 UTC Tokyo is already on May 11.
        assert!(
            should_fire_app_launch(Some(morning_ny), utc_ms(2026, 5, 10, 16, 0), tokyo).unwrap()
        );
    }

    #[test]
    fn describe_includes_interval_weekdays_and_ending() {
        let spec = TriggerSpec::Recurring(recurring(json!({
            "frequency": "weekly", "interval": 2, "date": "2026-01-05", "time": "09:00",
            "weekdays": ["WE", "MO"], "ending": "after_count", "endCount": 5
        })));
        assert_eq!(
            describe(&spec),
            "Every 2 weeks on Monday and Wednesday at 09:00 · 5 runs"
        );
    }

    #[test]
    fn trigger_input_round_trips_the_wire_shape() {
        let wire = json!({ "kind": "at", "spec": { "date": "2026-02-01", "time": "07:30" } });
        let spec: TriggerSpec = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(&spec).unwrap(), wire);
        let launch: TriggerSpec = serde_json::from_value(json!({ "kind": "app_launch" })).unwrap();
        assert_eq!(launch, TriggerSpec::AppLaunch);
        assert!(serde_json::from_value::<TriggerSpec>(json!({
            "kind": "recurring",
            "spec": { "frequency": "weekly", "interval": 1, "date": "2026-01-05", "time": "25:00", "weekdays": ["MO"], "ending": "never" }
        }))
        .is_err());
    }
}
