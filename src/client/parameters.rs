//! Interpret the parameter and request shapes used by the bundled Intervals.icu schema.

use std::collections::HashSet;

use anyhow::{Context, Result, bail, ensure};
use chrono::{NaiveDate, NaiveDateTime};
use reqwest::Url;
use serde_json::{Map, Value};

use super::{MAX_REQUEST, sensitive_field};

const WORKOUT: [&str; 4] = ["zwo", "mrc", "erg", "fit"];

fn personal(value: &Value) -> Result<()> {
    ensure!(
        value == "0" || value == 0,
        "Only the authenticated athlete (0) is supported"
    );
    Ok(())
}

// References name object DTOs, but their field definitions are not part of an operation.
fn validate_json(value: &Value, schema: &Value, depth: usize) -> Result<()> {
    ensure!(depth <= 64, "JSON is too deeply nested");
    let reference = schema["$ref"].as_str().and_then(|r| r.rsplit('/').next());
    if reference.is_some() || schema["type"] == "object" {
        ensure!(value.is_object(), "Expected a JSON object");
    } else if schema["type"] == "array" {
        ensure!(value.is_array(), "Expected a JSON array");
    }
    match value {
        Value::Array(values) => {
            for v in values {
                validate_json(v, &schema["items"], depth + 1)?;
            }
        }
        Value::Object(fields) => {
            if let Some(required) = schema["required"].as_array() {
                for name in required.iter().filter_map(Value::as_str) {
                    ensure!(
                        fields.contains_key(name),
                        "Missing required JSON field: {name}"
                    );
                }
            }
            let properties = &schema["properties"];
            for (key, v) in fields {
                ensure!(
                    !properties.is_object() || properties.get(key).is_some(),
                    "Unexpected JSON field"
                );
                ensure!(!sensitive_field(key), "Credential fields are not permitted");
                let name = key.to_ascii_lowercase().replace(['_', '-'], "");
                if name.ends_with("athleteid")
                    || (name == "id"
                        && matches!(
                            reference,
                            Some("AthleteUpdateDTO" | "AthleteTrainingPlanUpdate" | "SharedWith")
                        ))
                {
                    personal(v)?;
                }
                validate_json(v, &properties[key], depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn json_body(value: &Value, schema: &Value) -> Result<String> {
    ensure!(
        value.is_array() || value.is_object(),
        "Expected a JSON object or array"
    );
    validate_json(value, schema, 0)?;
    let body = serde_json::to_string(value).map_err(|_| anyhow::anyhow!("Invalid JSON input"))?;
    ensure!(body.len() <= MAX_REQUEST, "JSON exceeds 4 MiB limit");
    Ok(body)
}

fn scalar(name: &str, value: &Value, schema: &Value) -> Result<String> {
    match schema["type"].as_str() {
        Some("boolean") if value.is_boolean() => Ok(value.to_string()),
        Some("number") if value.is_number() => Ok(value.to_string()),
        Some("integer")
            if value
                .as_i64()
                .is_some_and(|i| schema["format"] != "int32" || i32::try_from(i).is_ok()) =>
        {
            Ok(value.to_string())
        }
        Some("string") => {
            let s = value
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .with_context(|| format!("Expected a nonempty string for {name}"))?;
            if let Some(choices) = schema["enum"].as_array() {
                ensure!(choices.contains(value), "Invalid choice for {name}");
            }
            if matches!(
                name,
                "date" | "oldest" | "newest" | "start" | "end" | "now" | "notBefore"
            ) {
                let day = s.len() == 10 && s.parse::<NaiveDate>().is_ok();
                let with_time = matches!(name, "oldest" | "newest" | "start" | "end")
                    && s.as_bytes().get(10) == Some(&b'T')
                    && s.parse::<NaiveDateTime>().is_ok();
                ensure!(day || with_time, "Invalid local ISO date for {name}");
            }
            Ok(s.to_owned())
        }
        _ => bail!("Invalid parameter type or range for {name}"),
    }
}

fn parameter(name: &str, value: &Value, schema: &Value, path: bool) -> Result<String> {
    let parts = if schema["type"] == "array" {
        let values = value
            .as_array()
            .with_context(|| format!("Expected array for {name}"))?;
        let items = &schema["items"];
        if !path && items["$ref"].is_string() {
            // ActivityFilter objects cannot be represented as a simple comma-separated list.
            return json_body(value, schema);
        }
        let parts = values
            .iter()
            .map(|v| scalar(name, v, items))
            .collect::<Result<Vec<_>>>()?;
        ensure!(
            !parts.is_empty() && parts.iter().all(|s| !s.contains(',')),
            "Expected comma-free items for {name}"
        );
        if schema["uniqueItems"] == true {
            ensure!(
                parts.iter().collect::<HashSet<_>>().len() == parts.len(),
                "Expected unique items for {name}"
            );
        }
        parts
    } else {
        vec![scalar(name, value, schema)?]
    };
    if path {
        for part in &parts {
            ensure!(
                !matches!(part.trim(), "." | "..")
                    && !part.contains(['/', '\\', '%', ';', '{', '}'])
                    && !part.contains(char::is_control),
                "Unsafe path segment for {name}"
            );
        }
    }
    Ok(parts.join(","))
}

fn suffix(template: &str, value: Option<&Value>) -> Result<String> {
    let workout =
        template.ends_with("/download{ext}") || template.ends_with("/download-workout{ext}");
    let ext = match value {
        None if !workout => return Ok(String::new()),
        Some(Value::String(s)) if s.is_empty() && !workout => return Ok(String::new()),
        Some(Value::String(s)) => s.strip_prefix('.').unwrap_or(s),
        _ => bail!("Expected a file extension"),
    };
    if workout {
        ensure!(
            WORKOUT.contains(&ext),
            "Expected workout extension zwo, mrc, erg or fit"
        );
    } else {
        ensure!(ext == "csv", "Expected .csv or no suffix");
    }
    Ok(format!(".{ext}"))
}

pub(super) fn target(operation: &Value, args: &Map<String, Value>) -> Result<Url> {
    let template = operation["path"]
        .as_str()
        .context("Missing operation path")?;
    let mut path = template.to_owned();
    let mut url = Url::parse("https://intervals.icu/api/v1")?;
    let declared = operation["parameters"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    for location in ["path", "query"] {
        let empty = Map::new();
        let fields = match args.get(location) {
            Some(Value::Object(fields)) => fields,
            Some(_) => bail!("Expected {location} object"),
            None => &empty,
        };
        let mut used = 0;
        for p in declared.iter().filter(|p| p["in"] == location) {
            let name = p["name"].as_str().context("Missing parameter name")?;
            let placeholder = format!("{{{name}}}");
            let value = fields.get(name);
            used += usize::from(value.is_some());
            let is_path = location == "path";
            let encoded = if is_path && matches!(name, "ext" | "format") {
                suffix(template, value)?
            } else if is_path && template.starts_with(&format!("/athlete/{placeholder}")) {
                if let Some(v) = value {
                    personal(v)?;
                }
                "0".to_owned()
            } else if let Some(v) = value {
                if name == "athleteId" {
                    personal(v)?;
                    "0".to_owned()
                } else {
                    parameter(name, v, &p["schema"], is_path)?
                }
            } else {
                ensure!(
                    !is_path && p["required"] != true,
                    "Missing {location} parameter: {name}"
                );
                continue;
            };
            if is_path {
                path = path.replace(&placeholder, &encoded);
            } else {
                ensure!(
                    name != "ext" || WORKOUT.contains(&encoded.as_str()),
                    "Expected query ext of zwo, mrc, erg or fit"
                );
                url.query_pairs_mut().append_pair(name, &encoded);
            }
        }
        ensure!(used == fields.len(), "Unexpected {location} parameter");
        if location == "query" && operation["operationId"] == "findBestEfforts" {
            ensure!(
                fields.contains_key("duration") || fields.contains_key("distance"),
                "findBestEfforts requires query duration or distance"
            );
        }
    }
    ensure!(!path.contains('{'), "Unresolved path parameter");
    url.path_segments_mut()
        .map_err(|_| anyhow::anyhow!("Invalid API base"))?
        .extend(path.trim_start_matches('/').split('/'));
    ensure!(url.as_str().len() <= 65536, "Request URL too long");
    Ok(url)
}
