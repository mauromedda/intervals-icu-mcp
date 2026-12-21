use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DateRange {
    /// First local date (YYYY-MM-DD), inclusive.
    #[schemars(extend("format" = "date"))]
    oldest: String,
    /// Last local date (YYYY-MM-DD), inclusive.
    #[schemars(extend("format" = "date"))]
    newest: String,
}

impl DateRange {
    pub(super) fn days(&self) -> Result<u32> {
        let first = day_number(&self.oldest).context("oldest must be a valid YYYY-MM-DD date")?;
        let last = day_number(&self.newest).context("newest must be a valid YYYY-MM-DD date")?;
        ensure!(first <= last, "newest must be on or after oldest");
        Ok(last - first + 1)
    }
}

// Gregorian days since 0001-01-01. Local calendar dates need no timezone conversion.
fn day_number(date: &str) -> Option<u32> {
    if date.len() != 10
        || !date.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        })
    {
        return None;
    }
    let year: u32 = date[..4].parse().ok()?;
    let month: usize = date[5..7].parse().ok()?;
    let day: u32 = date[8..].parse().ok()?;
    let mut lengths = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) {
        lengths[1] = 29;
    }
    if year == 0 || !(1..=12).contains(&month) || !(1..=lengths[month - 1]).contains(&day) {
        return None;
    }
    let y = year - 1;
    let past_years = y * 365 + y / 4 - y / 100 + y / 400;
    Some(past_years + lengths[..month - 1].iter().sum::<u32>() + day - 1)
}

#[derive(Default, Serialize)]
struct Metric {
    total: Option<f64>,
    samples: usize,
}

impl Metric {
    fn add(&mut self, value: &Value) {
        if let Some(number) = value.as_f64() {
            self.total = Some(self.total.unwrap_or_default() + number);
            self.samples += 1;
        }
    }
}

#[derive(Default, Serialize)]
struct ActivityTotals {
    records: usize,
    moving_seconds: Metric,
    distance_meters: Metric,
    training_load: Metric,
}

impl ActivityTotals {
    fn add(&mut self, activity: &Value) {
        self.records += 1;
        self.moving_seconds.add(&activity["moving_time"]);
        self.distance_meters.add(&activity["distance"]);
        self.training_load.add(&activity["icu_training_load"]);
    }
}

fn mean(records: &[Value], field: &str) -> Value {
    let mut metric = Metric::default();
    for record in records {
        metric.add(&record[field]);
    }
    json!({
        "mean": metric.total.map(|total| total / metric.samples as f64),
        "samples": metric.samples,
    })
}

fn label(value: &Value) -> &str {
    value
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown")
}

pub(super) fn summarize(range: &DateRange, activities: &Value, wellness: &Value) -> Result<Value> {
    let activities = activities["data"]
        .as_array()
        .filter(|records| records.iter().all(Value::is_object))
        .context("Expected a list of activity records from Intervals.icu")?;
    let wellness = wellness["data"]
        .as_array()
        .filter(|records| records.iter().all(Value::is_object))
        .context("Expected a list of wellness records from Intervals.icu")?;
    let mut totals = ActivityTotals::default();
    let mut by_sport = BTreeMap::<_, ActivityTotals>::new();
    let mut sources = BTreeMap::new();
    let mut devices = BTreeMap::new();
    for activity in activities {
        totals.add(activity);
        by_sport
            .entry(label(&activity["type"]))
            .or_default()
            .add(activity);
        *sources.entry(label(&activity["source"])).or_insert(0usize) += 1;
        *devices
            .entry(label(&activity["device_name"]))
            .or_insert(0usize) += 1;
    }
    Ok(json!({
        "oldest": range.oldest,
        "newest": range.newest,
        "days": range.days()?,
        "activities": totals,
        "by_sport": by_sport,
        "activity_sources": sources,
        "activity_devices": devices,
        "wellness": {
            "records": wellness.len(),
            "sleep_seconds": mean(wellness, "sleepSecs"),
            "resting_hr_bpm": mean(wellness, "restingHR"),
            "hrv": mean(wellness, "hrv"),
        },
        "notes": "Intervals.icu records may include hidden activities. Metrics use only reported samples; null means none. Wellness device attribution is unavailable. Training context, not medical advice."
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(oldest: &str, newest: &str) -> DateRange {
        DateRange {
            oldest: oldest.into(),
            newest: newest.into(),
        }
    }

    #[test]
    fn dates_are_strict_ordered_and_inclusive() {
        for invalid in [
            "2024-02-30",
            "1900-02-29",
            "2025-13-01",
            "2025-00-01",
            "2025-01-00",
            "2025-04-31",
            "2025-1-01",
            "2025-+1-01",
            "2025-01-01T00:00",
            "2025-01-01 ",
            "0000-01-01",
            "2025/01/01",
            "2025-é-12",
            "",
        ] {
            assert!(range(invalid, "2026-01-01").days().is_err(), "{invalid}");
            assert!(range("1900-01-01", invalid).days().is_err(), "{invalid}");
        }
        assert!(range("2025-01-01", "2024-12-31").days().is_err());
        assert_eq!(range("2000-02-28", "2000-03-01").days().unwrap(), 3);
        assert_eq!(range("2024-02-29", "2024-02-29").days().unwrap(), 1);
        assert_eq!(range("2024-12-02", "2025-01-01").days().unwrap(), 31);
    }

    #[test]
    fn summary_counts_samples_and_attributes_sources_without_guessing() {
        let dates = range("2025-01-01", "2025-01-03");
        let activities = json!({"data":[
            {"type":"Ride", "moving_time":900, "distance":5000.5, "icu_training_load":20,
             "source":"GARMIN_CONNECT", "device_name":"Edge"},
            {"type":"Ride", "moving_time":600, "source":"GARMIN_CONNECT", "device_name":"Edge"},
            {"type":"Run", "moving_time":200, "distance":0, "icu_training_load":null},
            {"source":"STRAVA"}
        ]});
        let wellness = json!({"data":[
            {"sleepSecs":27000, "restingHR":50, "hrv":null},
            {"sleepSecs":28800, "restingHR":null, "hrv":34.5}
        ]});
        let result = summarize(&dates, &activities, &wellness).unwrap();
        assert_eq!(result["days"], 3);
        assert_eq!(result["activities"]["records"], 4);
        assert_eq!(
            result["activities"]["moving_seconds"],
            json!({"total":1700.0,"samples":3})
        );
        assert_eq!(
            result["activities"]["training_load"],
            json!({"total":20.0,"samples":1})
        );
        assert_eq!(
            result["activities"]["distance_meters"],
            json!({"total":5000.5,"samples":2})
        );
        assert_eq!(
            result["by_sport"]["Ride"]["moving_seconds"]["total"],
            1500.0
        );
        assert_eq!(result["by_sport"]["unknown"]["records"], 1);
        assert_eq!(result["by_sport"]["Run"]["distance_meters"]["total"], 0.0);
        assert_eq!(result["activity_sources"]["STRAVA"], 1);
        assert_eq!(result["activity_devices"]["Edge"], 2);
        assert_eq!(result["activity_devices"]["unknown"], 2);
        assert_eq!(
            result["wellness"]["sleep_seconds"],
            json!({"mean":27900.0,"samples":2})
        );
        assert_eq!(
            result["wellness"]["resting_hr_bpm"],
            json!({"mean":50.0,"samples":1})
        );
        assert_eq!(result["wellness"]["hrv"]["mean"], 34.5);
        assert!(result.to_string().contains("not medical advice"));
    }

    #[test]
    fn missing_metrics_are_not_zero_and_invalid_payloads_are_not_empty_windows() {
        let dates = range("2025-01-01", "2025-01-01");
        let empty = json!({"data":[]});
        let result = summarize(&dates, &empty, &empty).unwrap();
        assert_eq!(
            result["activities"]["distance_meters"],
            json!({"total":null,"samples":0})
        );
        assert_eq!(result["wellness"]["hrv"], json!({"mean":null,"samples":0}));
        assert!(summarize(&dates, &json!({}), &empty).is_err());
        assert!(summarize(&dates, &empty, &json!({"data":{}})).is_err());
        let malformed = json!({"data":[null]});
        assert!(summarize(&dates, &malformed, &empty).is_err());
        assert!(summarize(&dates, &empty, &malformed).is_err());
    }
}
