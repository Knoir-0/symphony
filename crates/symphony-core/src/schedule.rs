//! Pure-Rust automation schedule specification, validation, and next-fire computation.
//!
//! Supports:
//! - Fixed minute intervals (`Interval { every_minutes, start_at }`)
//! - Local daily wall-clock times (`Daily { hour, minute, start_at }`)
//! - Local weekly schedules (`Weekly { weekdays, hour, minute, start_at }`, `0 = Sun ..= 6 = Sat`)
//! - Local monthly schedules (`Monthly { day_of_month, hour, minute, start_at }`, `1..=31` or `0` for last day)
//! - Standard 5-field cron expressions (`Cron { expression, start_at }`: `min hour dom month dow`)

use chrono::{
    DateTime, Datelike, Duration, Local, LocalResult, NaiveDate, NaiveDateTime, NaiveTime,
    TimeZone, Timelike, Utc,
};
use serde::{Deserialize, Serialize};

use crate::error::{Result, SymphonyError};

/// Maximum interval allowed for `AutomationSchedule::Interval` (30 days in minutes).
pub const MAX_INTERVAL_MINUTES: u32 = 43_200;

/// Declarative recurring schedule for a Symphony [`crate::domain::Automation`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AutomationSchedule {
    /// Fires every `every_minutes` minutes (`1..=43200`), optionally anchored to `start_at`.
    Interval {
        every_minutes: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_at: Option<DateTime<Utc>>,
    },
    /// Fires once per day at local `hour:minute` (`0..=23`, `0..=59`), optionally not before `start_at`.
    Daily {
        hour: u8,
        minute: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_at: Option<DateTime<Utc>>,
    },
    /// Fires on selected local weekdays (`0 = Sun ..= 6 = Sat`) at `hour:minute`,
    /// optionally not before `start_at`.
    Weekly {
        weekdays: Vec<u8>,
        hour: u8,
        minute: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_at: Option<DateTime<Utc>>,
    },
    /// Fires once per month on local `day_of_month` (`1..=31`, or `0` for the last day of each month;
    /// values larger than a month's length clamp to its last day) at `hour:minute`,
    /// optionally not before `start_at`.
    Monthly {
        day_of_month: u8,
        hour: u8,
        minute: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_at: Option<DateTime<Utc>>,
    },
    /// Standard 5-field cron expression (`minute hour day-of-month month day-of-week`)
    /// evaluated in the host's local timezone, optionally not before `start_at`.
    Cron {
        expression: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_at: Option<DateTime<Utc>>,
    },
}

impl Default for AutomationSchedule {
    fn default() -> Self {
        Self::Daily {
            hour: 9,
            minute: 0,
            start_at: None,
        }
    }
}

/// Parsed 5-field cron matcher.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedCron {
    minutes: [bool; 60],
    hours: [bool; 24],
    days_of_month: [bool; 32], // 1..=31
    months: [bool; 13],        // 1..=12
    days_of_week: [bool; 7],   // 0=Sun..=6=Sat
    dom_wildcard: bool,
    dow_wildcard: bool,
}

impl ParsedCron {
    fn parse(raw: &str) -> Result<Self> {
        let fields: Vec<&str> = raw.split_whitespace().collect();
        if fields.len() != 5 {
            return Err(SymphonyError::Validation(format!(
                "cron expression must have exactly 5 fields (minute hour day-of-month month day-of-week), got {}",
                fields.len()
            )));
        }

        let mut minutes = [false; 60];
        parse_cron_field(fields[0], 0, 59, false, &mut minutes)?;

        let mut hours = [false; 24];
        parse_cron_field(fields[1], 0, 23, false, &mut hours)?;

        let dom_wildcard = fields[2] == "*";
        let mut days_of_month = [false; 32];
        parse_cron_field(fields[2], 1, 31, false, &mut days_of_month)?;

        let mut months = [false; 13];
        parse_cron_field(fields[3], 1, 12, false, &mut months)?;

        let dow_wildcard = fields[4] == "*";
        let mut days_of_week = [false; 7];
        parse_cron_field(fields[4], 0, 6, true, &mut days_of_week)?;

        Ok(Self {
            minutes,
            hours,
            days_of_month,
            months,
            days_of_week,
            dom_wildcard,
            dow_wildcard,
        })
    }

    fn matches_date(&self, date: NaiveDate) -> bool {
        let month = date.month() as usize;
        if month >= self.months.len() || !self.months[month] {
            return false;
        }
        let dom = date.day() as usize;
        let dow = date.weekday().num_days_from_sunday() as usize;
        let dom_match = dom < self.days_of_month.len() && self.days_of_month[dom];
        let dow_match = dow < self.days_of_week.len() && self.days_of_week[dow];

        // Standard Vixie cron semantics: if both DOM and DOW are restricted, match either.
        if !self.dom_wildcard && !self.dow_wildcard {
            dom_match || dow_match
        } else {
            dom_match && dow_match
        }
    }

    fn next_naive_after(&self, after: NaiveDateTime) -> Result<NaiveDateTime> {
        // Start searching at the next whole minute strictly after `after`.
        let mut candidate = after
            .with_second(0)
            .and_then(|dt| dt.with_nanosecond(0))
            .unwrap_or(after)
            + Duration::minutes(1);

        let max_date = candidate.date() + Duration::days(366 * 4);
        while candidate.date() <= max_date {
            if !self.matches_date(candidate.date()) {
                let next_day = candidate.date().succ_opt().ok_or_else(|| {
                    SymphonyError::Validation("cron date overflow while searching next run".into())
                })?;
                candidate = next_day.and_hms_opt(0, 0, 0).ok_or_else(|| {
                    SymphonyError::Validation("invalid midnight timestamp".into())
                })?;
                continue;
            }

            let h = candidate.hour() as usize;
            if !self.hours[h] {
                if let Some(next_h) = ((h + 1)..24).find(|&hh| self.hours[hh]) {
                    candidate = candidate
                        .date()
                        .and_hms_opt(next_h as u32, 0, 0)
                        .ok_or_else(|| {
                            SymphonyError::Validation("invalid hour timestamp".into())
                        })?;
                } else {
                    let next_day = candidate
                        .date()
                        .succ_opt()
                        .ok_or_else(|| SymphonyError::Validation("cron date overflow".into()))?;
                    candidate = next_day.and_hms_opt(0, 0, 0).ok_or_else(|| {
                        SymphonyError::Validation("invalid midnight timestamp".into())
                    })?;
                }
                continue;
            }

            let m = candidate.minute() as usize;
            if !self.minutes[m] {
                if let Some(next_m) = ((m + 1)..60).find(|&mm| self.minutes[mm]) {
                    candidate = candidate
                        .date()
                        .and_hms_opt(h as u32, next_m as u32, 0)
                        .ok_or_else(|| {
                            SymphonyError::Validation("invalid minute timestamp".into())
                        })?;
                    return Ok(candidate);
                } else {
                    // Advance to next hour and re-evaluate.
                    candidate += Duration::minutes((60 - m) as i64);
                    continue;
                }
            }

            return Ok(candidate);
        }

        Err(SymphonyError::Validation(
            "cron expression never matches within the next 4 years".into(),
        ))
    }
}

fn parse_cron_field(
    field: &str,
    min: u32,
    max: u32,
    allow_sunday_seven: bool,
    out: &mut [bool],
) -> Result<()> {
    if field.trim().is_empty() {
        return Err(SymphonyError::Validation("empty cron field".into()));
    }

    for part in field.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(SymphonyError::Validation(format!(
                "empty item in cron field '{field}'"
            )));
        }

        let (range_part, step) = match part.split_once('/') {
            Some((lhs, rhs)) => {
                let s: u32 = rhs.parse().map_err(|_| {
                    SymphonyError::Validation(format!("invalid cron step '{rhs}' in '{field}'"))
                })?;
                if s == 0 {
                    return Err(SymphonyError::Validation(format!(
                        "cron step must be >= 1 in '{field}'"
                    )));
                }
                (lhs, s)
            }
            None => (part, 1),
        };

        let parse_val = |raw: &str| -> Result<u32> {
            let v: u32 = raw.parse().map_err(|_| {
                SymphonyError::Validation(format!("invalid cron value '{raw}' in '{field}'"))
            })?;
            let normalized = if allow_sunday_seven && v == 7 { 0 } else { v };
            if normalized < min || normalized > max {
                return Err(SymphonyError::Validation(format!(
                    "cron value {v} out of bounds ({min}..={max}) in '{field}'"
                )));
            }
            Ok(normalized)
        };

        let (start, end) = if range_part == "*" {
            (min, max)
        } else if let Some((a, b)) = range_part.split_once('-') {
            let start = parse_val(a)?;
            let end_raw: u32 = b.parse().map_err(|_| {
                SymphonyError::Validation(format!("invalid cron range end '{b}' in '{field}'"))
            })?;
            let end = if allow_sunday_seven && end_raw == 7 {
                // e.g. 5-7 means Fri, Sat, Sun -> handle wrap cleanly below
                7
            } else {
                parse_val(b)?
            };
            if end < start {
                return Err(SymphonyError::Validation(format!(
                    "cron range '{range_part}' has start > end in '{field}'"
                )));
            }
            (start, end)
        } else {
            let single = parse_val(range_part)?;
            if part.contains('/') {
                (single, max)
            } else {
                (single, single)
            }
        };

        let mut v = start;
        while v <= end {
            let idx = if allow_sunday_seven && v == 7 { 0 } else { v } as usize;
            if idx < out.len() {
                out[idx] = true;
            }
            v = v.saturating_add(step);
        }
    }

    if !out.iter().any(|&b| b) {
        return Err(SymphonyError::Validation(format!(
            "cron field '{field}' matches no values"
        )));
    }
    Ok(())
}

/// Validates an [`AutomationSchedule`] before persisting or evaluating it.
pub fn validate_schedule(schedule: &AutomationSchedule) -> Result<()> {
    match schedule {
        AutomationSchedule::Interval {
            every_minutes,
            start_at: _,
        } => {
            if *every_minutes == 0 || *every_minutes > MAX_INTERVAL_MINUTES {
                return Err(SymphonyError::Validation(format!(
                    "interval must be between 1 and {MAX_INTERVAL_MINUTES} minutes"
                )));
            }
            Ok(())
        }
        AutomationSchedule::Daily {
            hour,
            minute,
            start_at: _,
        } => validate_hm(*hour, *minute),
        AutomationSchedule::Weekly {
            weekdays,
            hour,
            minute,
            start_at: _,
        } => {
            validate_hm(*hour, *minute)?;
            if weekdays.is_empty() {
                return Err(SymphonyError::Validation(
                    "weekly schedule must select at least one weekday".into(),
                ));
            }
            if weekdays.iter().any(|&d| d > 6) {
                return Err(SymphonyError::Validation(
                    "weekly schedule weekdays must be in 0..=6 (0=Sun..6=Sat)".into(),
                ));
            }
            Ok(())
        }
        AutomationSchedule::Monthly {
            day_of_month,
            hour,
            minute,
            start_at: _,
        } => {
            validate_hm(*hour, *minute)?;
            if *day_of_month > 31 {
                return Err(SymphonyError::Validation(format!(
                    "monthly day_of_month must be 0 (last day) or 1..=31, got {day_of_month}"
                )));
            }
            Ok(())
        }
        AutomationSchedule::Cron {
            expression,
            start_at: _,
        } => {
            let parsed = ParsedCron::parse(expression)?;
            // Ensure it actually produces at least one match in the next 4 years.
            let now_naive = Local::now().naive_local();
            let _ = parsed.next_naive_after(now_naive)?;
            Ok(())
        }
    }
}

fn validate_hm(hour: u8, minute: u8) -> Result<()> {
    if hour > 23 {
        return Err(SymphonyError::Validation(format!(
            "hour must be 0..=23, got {hour}"
        )));
    }
    if minute > 59 {
        return Err(SymphonyError::Validation(format!(
            "minute must be 0..=59, got {minute}"
        )));
    }
    Ok(())
}

/// Converts a local `NaiveDateTime` to `DateTime<Utc>`, gracefully handling DST gaps/overlaps.
fn local_naive_to_utc(naive: NaiveDateTime) -> DateTime<Utc> {
    match Local.from_local_datetime(&naive) {
        LocalResult::Single(dt) => dt.with_timezone(&Utc),
        LocalResult::Ambiguous(earliest, _) => earliest.with_timezone(&Utc),
        LocalResult::None => {
            // Spring-forward DST gap: shift forward 1 hour to the next valid local instant.
            let shifted = naive + Duration::hours(1);
            match Local.from_local_datetime(&shifted) {
                LocalResult::Single(dt) => dt.with_timezone(&Utc),
                LocalResult::Ambiguous(earliest, _) => earliest.with_timezone(&Utc),
                LocalResult::None => Utc.from_utc_datetime(&shifted),
            }
        }
    }
}

/// Computes the next UTC fire instant strictly after `after_utc`.
pub fn compute_next_run_at(
    schedule: &AutomationSchedule,
    after_utc: DateTime<Utc>,
) -> Result<DateTime<Utc>> {
    validate_schedule(schedule)?;

    match schedule {
        AutomationSchedule::Interval {
            every_minutes,
            start_at,
        } => {
            let step = Duration::minutes(i64::from(*every_minutes));
            match start_at {
                None => Ok(after_utc + step),
                Some(anchor) => {
                    if *anchor > after_utc {
                        return Ok(*anchor);
                    }
                    let step_secs = i64::from(*every_minutes) * 60;
                    let elapsed_secs = (after_utc - *anchor).num_seconds();
                    let steps = (elapsed_secs / step_secs).checked_add(1).ok_or_else(|| {
                        SymphonyError::Validation("interval start time overflow".into())
                    })?;
                    let offset_secs = steps.checked_mul(step_secs).ok_or_else(|| {
                        SymphonyError::Validation("interval start time overflow".into())
                    })?;
                    let offset = Duration::try_seconds(offset_secs).ok_or_else(|| {
                        SymphonyError::Validation("interval start time overflow".into())
                    })?;
                    anchor.checked_add_signed(offset).ok_or_else(|| {
                        SymphonyError::Validation("interval next run timestamp overflow".into())
                    })
                }
            }
        }
        AutomationSchedule::Daily {
            hour,
            minute,
            start_at,
        } => {
            let anchor_active = matches!(start_at, Some(a) if *a > after_utc);
            let floor_utc = if anchor_active {
                start_at.unwrap()
            } else {
                after_utc
            };
            let local_floor = floor_utc.with_timezone(&Local).naive_local();
            let target_time = NaiveTime::from_hms_opt(*hour as u32, *minute as u32, 0)
                .ok_or_else(|| SymphonyError::Validation("invalid daily time".into()))?;
            let today_candidate = local_floor.date().and_time(target_time);
            let fits_today = if anchor_active {
                today_candidate >= local_floor
            } else {
                today_candidate > local_floor
            };
            let chosen = if fits_today {
                today_candidate
            } else {
                let tomorrow = local_floor
                    .date()
                    .succ_opt()
                    .ok_or_else(|| SymphonyError::Validation("date overflow".into()))?;
                tomorrow.and_time(target_time)
            };
            Ok(local_naive_to_utc(chosen))
        }
        AutomationSchedule::Weekly {
            weekdays,
            hour,
            minute,
            start_at,
        } => {
            let anchor_active = matches!(start_at, Some(a) if *a > after_utc);
            let floor_utc = if anchor_active {
                start_at.unwrap()
            } else {
                after_utc
            };
            let local_floor = floor_utc.with_timezone(&Local).naive_local();
            let target_time = NaiveTime::from_hms_opt(*hour as u32, *minute as u32, 0)
                .ok_or_else(|| SymphonyError::Validation("invalid weekly time".into()))?;

            for offset in 0..=7_i64 {
                let date = local_floor.date() + Duration::days(offset);
                let dow = date.weekday().num_days_from_sunday() as u8;
                if !weekdays.contains(&dow) {
                    continue;
                }
                let candidate = date.and_time(target_time);
                let valid = if anchor_active {
                    candidate >= local_floor
                } else {
                    candidate > local_floor
                };
                if valid {
                    return Ok(local_naive_to_utc(candidate));
                }
            }

            Err(SymphonyError::Validation(
                "could not resolve next weekly schedule instant".into(),
            ))
        }
        AutomationSchedule::Monthly {
            day_of_month,
            hour,
            minute,
            start_at,
        } => {
            let anchor_active = matches!(start_at, Some(a) if *a > after_utc);
            let floor_utc = if anchor_active {
                start_at.unwrap()
            } else {
                after_utc
            };
            let local_floor = floor_utc.with_timezone(&Local).naive_local();
            let target_time = NaiveTime::from_hms_opt(*hour as u32, *minute as u32, 0)
                .ok_or_else(|| SymphonyError::Validation("invalid monthly time".into()))?;

            let mut year = local_floor.year();
            let mut month = local_floor.month();
            for _ in 0..24 {
                let last_day = days_in_month(year, month);
                let day = if *day_of_month == 0 {
                    last_day
                } else {
                    u32::from(*day_of_month).min(last_day)
                };
                let date = NaiveDate::from_ymd_opt(year, month, day)
                    .ok_or_else(|| SymphonyError::Validation("invalid monthly date".into()))?;
                let candidate = date.and_time(target_time);
                let valid = if anchor_active {
                    candidate >= local_floor
                } else {
                    candidate > local_floor
                };
                if valid {
                    return Ok(local_naive_to_utc(candidate));
                }
                if month == 12 {
                    year += 1;
                    month = 1;
                } else {
                    month += 1;
                }
            }

            Err(SymphonyError::Validation(
                "could not resolve next monthly schedule instant".into(),
            ))
        }
        AutomationSchedule::Cron {
            expression,
            start_at,
        } => {
            let parsed = ParsedCron::parse(expression)?;
            let anchor_active = matches!(start_at, Some(a) if *a > after_utc);
            let local_search = if anchor_active {
                let anchor_naive = start_at.unwrap().with_timezone(&Local).naive_local();
                // Allow exact minute match when `anchor_naive` lands on a whole minute.
                if anchor_naive.second() == 0 && anchor_naive.nanosecond() == 0 {
                    anchor_naive - Duration::minutes(1)
                } else {
                    anchor_naive
                }
            } else {
                after_utc.with_timezone(&Local).naive_local()
            };
            let next_naive = parsed.next_naive_after(local_search)?;
            Ok(local_naive_to_utc(next_naive))
        }
    }
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let (next_year, next_month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    NaiveDate::from_ymd_opt(next_year, next_month, 1)
        .and_then(|d| d.pred_opt())
        .map(|d| d.day())
        .unwrap_or(28)
}

fn format_ordinal(day: u8) -> String {
    let suffix = match day % 100 {
        11..=13 => "th",
        _ => match day % 10 {
            1 => "st",
            2 => "nd",
            3 => "rd",
            _ => "th",
        },
    };
    format!("{day}{suffix}")
}

fn append_start_at(base: String, start_at: &Option<DateTime<Utc>>) -> String {
    match start_at {
        Some(anchor) => {
            let local_stamp = anchor.with_timezone(&Local).format("%b %d, %H:%M");
            format!("{base} · from {local_stamp}")
        }
        None => base,
    }
}

/// Returns a concise, human-readable label for a schedule (used in logs and API summaries).
pub fn describe_schedule(schedule: &AutomationSchedule) -> String {
    match schedule {
        AutomationSchedule::Interval {
            every_minutes,
            start_at,
        } => {
            let base = if *every_minutes % 1440 == 0 {
                let days = *every_minutes / 1440;
                if days == 1 {
                    "Every day".into()
                } else {
                    format!("Every {days} days")
                }
            } else if *every_minutes % 60 == 0 {
                let hrs = *every_minutes / 60;
                if hrs == 1 {
                    "Every hour".into()
                } else {
                    format!("Every {hrs} hours")
                }
            } else {
                format!("Every {every_minutes} min")
            };
            append_start_at(base, start_at)
        }
        AutomationSchedule::Daily {
            hour,
            minute,
            start_at,
        } => append_start_at(format!("Daily at {:02}:{:02}", hour, minute), start_at),
        AutomationSchedule::Weekly {
            weekdays,
            hour,
            minute,
            start_at,
        } => {
            const NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
            let mut sorted = weekdays.clone();
            sorted.sort_unstable();
            sorted.dedup();
            let days_str: Vec<&str> = sorted
                .iter()
                .filter_map(|&d| NAMES.get(d as usize).copied())
                .collect();
            append_start_at(
                format!("{} at {:02}:{:02}", days_str.join(", "), hour, minute),
                start_at,
            )
        }
        AutomationSchedule::Monthly {
            day_of_month,
            hour,
            minute,
            start_at,
        } => {
            let base = if *day_of_month == 0 {
                format!("Last day of month at {:02}:{:02}", hour, minute)
            } else {
                format!(
                    "Monthly on the {} at {:02}:{:02}",
                    format_ordinal(*day_of_month),
                    hour,
                    minute
                )
            };
            append_start_at(base, start_at)
        }
        AutomationSchedule::Cron {
            expression,
            start_at,
        } => append_start_at(format!("Cron: {}", expression.trim()), start_at),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_schedule_validation_and_next_run() {
        let sched = AutomationSchedule::Interval {
            every_minutes: 30,
            start_at: None,
        };
        validate_schedule(&sched).unwrap();
        let now = Utc::now();
        let next = compute_next_run_at(&sched, now).unwrap();
        assert_eq!((next - now).num_minutes(), 30);
        assert_eq!(describe_schedule(&sched), "Every 30 min");

        assert!(validate_schedule(&AutomationSchedule::Interval {
            every_minutes: 0,
            start_at: None,
        })
        .is_err());
        assert!(validate_schedule(&AutomationSchedule::Interval {
            every_minutes: MAX_INTERVAL_MINUTES + 1,
            start_at: None,
        })
        .is_err());
    }

    #[test]
    fn interval_schedule_with_start_at_waits_or_aligns_to_grid() {
        let anchor = Utc.with_ymd_and_hms(2026, 12, 20, 8, 0, 0).unwrap();
        let sched = AutomationSchedule::Interval {
            every_minutes: 120,
            start_at: Some(anchor),
        };

        // Before start_at: first run waits until start_at.
        let before = Utc.with_ymd_and_hms(2026, 12, 20, 6, 15, 0).unwrap();
        assert_eq!(compute_next_run_at(&sched, before).unwrap(), anchor);

        // Exactly at start_at: next run advances one interval strictly forward.
        assert_eq!(
            compute_next_run_at(&sched, anchor).unwrap(),
            Utc.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap()
        );

        // After start_at (11:30): aligns to the next 2-hour grid slot (12:00).
        let mid = Utc.with_ymd_and_hms(2026, 12, 20, 11, 30, 0).unwrap();
        assert_eq!(
            compute_next_run_at(&sched, mid).unwrap(),
            Utc.with_ymd_and_hms(2026, 12, 20, 12, 0, 0).unwrap()
        );

        // Exactly on a subsequent grid slot (12:00): advances to 14:00.
        let on_slot = Utc.with_ymd_and_hms(2026, 12, 20, 12, 0, 0).unwrap();
        assert_eq!(
            compute_next_run_at(&sched, on_slot).unwrap(),
            Utc.with_ymd_and_hms(2026, 12, 20, 14, 0, 0).unwrap()
        );

        // Backwards-compatible deserialization when start_at is omitted.
        let legacy: AutomationSchedule =
            serde_json::from_str(r#"{"kind":"interval","every_minutes":60}"#).unwrap();
        assert_eq!(
            legacy,
            AutomationSchedule::Interval {
                every_minutes: 60,
                start_at: None,
            }
        );
    }

    #[test]
    fn daily_and_weekly_schedules_always_advance_forward() {
        let now = Utc::now();
        let daily = AutomationSchedule::Daily {
            hour: 9,
            minute: 15,
            start_at: None,
        };
        let next_daily = compute_next_run_at(&daily, now).unwrap();
        assert!(next_daily > now);
        assert!(next_daily <= now + Duration::hours(25));

        let weekly = AutomationSchedule::Weekly {
            weekdays: vec![1, 3, 5],
            hour: 8,
            minute: 30,
            start_at: None,
        };
        let next_weekly = compute_next_run_at(&weekly, now).unwrap();
        assert!(next_weekly > now);
        assert!(next_weekly <= now + Duration::days(7));
        assert_eq!(describe_schedule(&weekly), "Mon, Wed, Fri at 08:30");

        assert!(validate_schedule(&AutomationSchedule::Weekly {
            weekdays: vec![],
            hour: 9,
            minute: 0,
            start_at: None,
        })
        .is_err());

        // Backwards-compatible deserialization when start_at is omitted.
        let legacy_daily: AutomationSchedule =
            serde_json::from_str(r#"{"kind":"daily","hour":9,"minute":0}"#).unwrap();
        assert_eq!(
            legacy_daily,
            AutomationSchedule::Daily {
                hour: 9,
                minute: 0,
                start_at: None,
            }
        );
    }

    #[test]
    fn monthly_schedule_clamps_short_months_and_respects_start_at() {
        let feb_1 = local_naive_to_utc(
            NaiveDate::from_ymd_opt(2026, 2, 1)
                .unwrap()
                .and_hms_opt(8, 0, 0)
                .unwrap(),
        );
        // Day 31 in Feb 2026 (non-leap) clamps to Feb 28.
        let sched_31 = AutomationSchedule::Monthly {
            day_of_month: 31,
            hour: 9,
            minute: 0,
            start_at: None,
        };
        let next = compute_next_run_at(&sched_31, feb_1).unwrap();
        let expected_feb_28 = local_naive_to_utc(
            NaiveDate::from_ymd_opt(2026, 2, 28)
                .unwrap()
                .and_hms_opt(9, 0, 0)
                .unwrap(),
        );
        assert_eq!(next, expected_feb_28);
        assert_eq!(describe_schedule(&sched_31), "Monthly on the 31st at 09:00");

        // Last day (0) in leap year Feb 2028 resolves to Feb 29.
        let feb_2028 = local_naive_to_utc(
            NaiveDate::from_ymd_opt(2028, 2, 10)
                .unwrap()
                .and_hms_opt(8, 0, 0)
                .unwrap(),
        );
        let sched_last = AutomationSchedule::Monthly {
            day_of_month: 0,
            hour: 18,
            minute: 30,
            start_at: None,
        };
        let next_leap = compute_next_run_at(&sched_last, feb_2028).unwrap();
        let expected_feb_29 = local_naive_to_utc(
            NaiveDate::from_ymd_opt(2028, 2, 29)
                .unwrap()
                .and_hms_opt(18, 30, 0)
                .unwrap(),
        );
        assert_eq!(next_leap, expected_feb_29);
        assert_eq!(describe_schedule(&sched_last), "Last day of month at 18:30");

        // Future start_at delays the first daily/monthly run until at or after start_at.
        let future_anchor = local_naive_to_utc(
            NaiveDate::from_ymd_opt(2026, 4, 15)
                .unwrap()
                .and_hms_opt(9, 0, 0)
                .unwrap(),
        );
        let delayed_daily = AutomationSchedule::Daily {
            hour: 9,
            minute: 0,
            start_at: Some(future_anchor),
        };
        assert_eq!(
            compute_next_run_at(&delayed_daily, feb_1).unwrap(),
            future_anchor
        );

        assert!(validate_schedule(&AutomationSchedule::Monthly {
            day_of_month: 32,
            hour: 9,
            minute: 0,
            start_at: None,
        })
        .is_err());
    }

    #[test]
    fn cron_parser_handles_steps_ranges_lists_and_rejects_invalid() {
        let parsed = ParsedCron::parse("*/15 9-17 * * 1-5").unwrap();
        let start = NaiveDate::from_ymd_opt(2026, 6, 1) // Monday
            .unwrap()
            .and_hms_opt(9, 10, 0)
            .unwrap();
        let next = parsed.next_naive_after(start).unwrap();
        assert_eq!(
            next,
            NaiveDate::from_ymd_opt(2026, 6, 1)
                .unwrap()
                .and_hms_opt(9, 15, 0)
                .unwrap()
        );

        // Friday 17:50 should jump to Monday 09:00
        let friday_late = NaiveDate::from_ymd_opt(2026, 6, 5)
            .unwrap()
            .and_hms_opt(17, 50, 0)
            .unwrap();
        let monday_morning = parsed.next_naive_after(friday_late).unwrap();
        assert_eq!(
            monday_morning,
            NaiveDate::from_ymd_opt(2026, 6, 8)
                .unwrap()
                .and_hms_opt(9, 0, 0)
                .unwrap()
        );

        // Sunday as 7
        let sun = ParsedCron::parse("0 10 * * 7").unwrap();
        let sat = NaiveDate::from_ymd_opt(2026, 6, 6)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap();
        let next_sun = sun.next_naive_after(sat).unwrap();
        assert_eq!(
            next_sun,
            NaiveDate::from_ymd_opt(2026, 6, 7)
                .unwrap()
                .and_hms_opt(10, 0, 0)
                .unwrap()
        );

        // Invalid expressions
        assert!(ParsedCron::parse("* * *").is_err());
        assert!(ParsedCron::parse("60 * * * *").is_err());
        assert!(ParsedCron::parse("*/0 * * * *").is_err());
        assert!(validate_schedule(&AutomationSchedule::Cron {
            expression: "0 0 30 2 *".into(), // Feb 30 never occurs
            start_at: None,
        })
        .is_err());
    }
}
