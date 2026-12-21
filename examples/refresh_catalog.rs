//! Offline projection of the pinned public document. No network or credentials.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use clap::Parser;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const SOURCE_URL: &str = "https://intervals.icu/api/v1/docs";
const SOURCE_SHA256: &str = "e42e866b5eb5da6469c9c442c8abdc48112e48e9d4afeaa6dd572ce74ea743d9";

/// Generate the embedded operation catalog and coverage report without fetching anything.
#[derive(Parser)]
struct Args {
    /// Local, unmodified public OpenAPI JSON.
    source: PathBuf,
    /// Fail on differences instead of overwriting generated files.
    #[arg(long)]
    check: bool,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let raw = fs::read(&args.source).context("Cannot read local OpenAPI file")?;
    let catalog = build_catalog(&raw, SOURCE_SHA256, REVIEWED)?;
    for (name, text) in [
        ("data/catalog.json", render_catalog(&catalog)?),
        ("docs/coverage.md", render_coverage(&catalog)?),
    ] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(name);
        if args.check {
            ensure!(
                fs::read(&path).with_context(|| format!("Cannot read {name}"))? == text.as_bytes(),
                "Generated file is stale: {name}"
            );
        } else {
            fs::write(&path, text).with_context(|| format!("Cannot write {name}"))?;
        }
    }
    Ok(())
}

fn build_catalog(raw: &[u8], pin: &str, review: &[Review]) -> Result<Value> {
    ensure!(
        format!("{:x}", Sha256::digest(raw)) == pin,
        "Source SHA-256 mismatch; review the new snapshot before repinning"
    );
    let spec: Value = serde_json::from_slice(raw).context("Invalid OpenAPI JSON")?;
    let mut policy = BTreeMap::new();
    for &entry in review {
        let (id, method, access, _) = entry;
        ensure!(policy.insert(id, entry).is_none(), "duplicate review: {id}");
        ensure!(
            matches!(access, "write" | "blocked") || (access == "read" && method == "GET"),
            "Invalid access review: {id}"
        );
    }
    let mut operations = json!({});
    for (path, methods) in spec["paths"].as_object().context("Missing paths")? {
        let path = path
            .strip_prefix("/api/v1")
            .filter(|p| p.starts_with('/'))
            .context("Unexpected API prefix")?;
        for (verb, op) in methods.as_object().context("Invalid path definition")? {
            let id = op["operationId"].as_str().context("Missing operation ID")?;
            ensure!(operations.get(id).is_none(), "duplicate operation ID: {id}");
            let entry = policy
                .remove(id)
                .with_context(|| format!("Unreviewed operation: {id}"))?;
            operations[id] = project_operation(path, verb, op, entry)?;
        }
    }
    ensure!(
        policy.is_empty(),
        "Reviewed operations missing from source: {:?}",
        policy.keys()
    );
    let mut schemas = spec["components"]["schemas"].clone();
    schemas
        .as_object_mut()
        .context("Missing component schemas")?
        .values_mut()
        .for_each(strip_prose);
    let mut catalog = json!({
        "source": {
            "url": SOURCE_URL, "sha256": pin,
            "openapi": spec["openapi"], "version": spec["info"]["version"]
        },
        "operations": operations, "schemas": schemas
    });
    // Also deterministic if a downstream crate activates serde_json's preserve_order feature.
    catalog.sort_all_objects();
    Ok(catalog)
}

fn project_operation(path: &str, verb: &str, op: &Value, entry: Review) -> Result<Value> {
    let (id, method, access, label) = entry;
    ensure!(method.eq_ignore_ascii_case(verb), "Method changed: {id}");
    let mut out = json!({
        "operationId": id, "method": method, "path": path, "access": access,
        "label": label, "tags": op["tags"], "parameters": [], "responses": {}
    });
    if let Some(params) = op.get("parameters") {
        let mut params = params.as_array().context("Invalid parameters")?.clone();
        // The pinned comparison-curve prose is conditional despite required flags.
        if matches!(
            id,
            "listAthletePowerCurves" | "listAthletePaceCurves" | "listAthleteHRCurves"
        ) {
            for p in &mut params {
                if matches!(p["name"].as_str(), Some("f1" | "f2" | "f3")) {
                    p["required"] = json!(false);
                }
            }
        }
        out["parameters"] = Value::Array(params);
    }
    for (code, response) in op["responses"].as_object().context("Missing responses")? {
        if code.starts_with('2') || code == "default" {
            out["responses"][code] = response.clone();
        }
    }
    if let Some(body) = op.get("requestBody") {
        out["requestBody"] = json!({
            "required": body["required"].as_bool().unwrap_or(false),
            "content": body["content"]
        });
        let schema = &body["content"]["application/json"]["schema"];
        if schema["properties"]["file"]["format"] == "binary" {
            out["multipart"] = json!(true);
        }
    }
    strip_prose(&mut out);
    Ok(out)
}

fn strip_prose(node: &mut Value) {
    match node {
        Value::Object(object) => {
            object.retain(|k, _| {
                !matches!(
                    k.as_str(),
                    "description" | "summary" | "example" | "examples" | "externalDocs"
                )
            });
            for (key, value) in object {
                if key == "properties" {
                    // A real field may itself be named "description".
                    if let Some(fields) = value.as_object_mut() {
                        fields.values_mut().for_each(strip_prose);
                    }
                } else {
                    strip_prose(value);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(strip_prose),
        _ => {}
    }
}

// One compact line per operation or schema keeps regeneration diffs local.
fn render_catalog(catalog: &Value) -> Result<String> {
    let mut sections = Vec::new();
    for key in ["source", "operations", "schemas"] {
        let records = catalog[key]
            .as_object()
            .context("Invalid catalog section")?;
        let mut lines = Vec::new();
        for (name, value) in records {
            lines.push(format!("    {}: {value}", serde_json::to_string(name)?));
        }
        sections.push(format!("  \"{key}\": {{\n{}\n  }}", lines.join(",\n")));
    }
    Ok(format!("{{\n{}\n}}\n", sections.join(",\n")))
}

fn render_coverage(catalog: &Value) -> Result<String> {
    let source = &catalog["source"];
    let url = source["url"].as_str().context("Missing URL")?;
    let version = source["version"].as_str().context("Missing API version")?;
    let openapi = source["openapi"]
        .as_str()
        .context("Missing OpenAPI version")?;
    let hash = source["sha256"].as_str().context("Missing pin")?;
    let operations = catalog["operations"]
        .as_object()
        .context("Missing operations")?;
    let schemas = catalog["schemas"]
        .as_object()
        .context("Missing schemas")?
        .len();
    let paths = operations
        .values()
        .filter_map(|op| op["path"].as_str())
        .collect::<BTreeSet<_>>()
        .len();
    let count = |access: &str| {
        operations
            .values()
            .filter(|op| op["access"] == access)
            .count()
    };
    let mut report = format!(
        r#"# Intervals.icu operation coverage

Generated from <{url}> (OpenAPI {openapi}, API {version}).
Raw SHA-256: `{hash}`.

{paths} paths, {} operations, {schemas} schemas. **{} read**, **{} write**, **{} blocked**.
This is a reviewed contract, not live verification. Paths are relative to `/api/v1`.
The runtime uses only the embedded JSON; discovery includes blocked operations.
Search matches all whitespace-separated terms against IDs, tags, methods, paths,
access and local labels. Results are ordered by operation ID, with a zero-based
offset and 1–50 entries per page. Look up schemas by name or by local `$ref`.
The labels and access decisions are local; upstream documentation text is omitted.

## Access decisions

- `read`: reviewed GETs with no documented mutation. Sensitive results still require
  client redaction, including athlete API keys, invitation tokens and folder share tokens.
  `getAthlete` is a personal read; `getAthleteConnections` describes connection status.
- `write`: require write safeguards, including `calcDistanceEtc` (a recalculating GET).
  POST downloads/conversions also use this gate because they submit data, even where
  no persistent change is documented. `downloadWorkout` describes bearer-based athlete
  selection; for an explicit athlete see `downloadWorkoutForAthlete`.
- `blocked`: account or credential operations, multi-athlete account/plan access,
  sharing and visibility management (including folders and custom items), range-based
  event deletion and recursive folder deletion. `deleteEventsBulk` instead targets
  explicit IDs. For `deleteEvent` and `deleteWorkout`, never request `others=true`:
  that can cascade to related records.

Chat access management (`updateChatBlocked`) and sending or editing messages
(`sendMessage`, `updateMessage`, including coaching requests and answers) are blocked.
`listChats`, `listMessages` and `showChat` are reads. `deleteMessage` and
`updateLastSeenMessageId` are guarded writes.

## Contract caveats

- Templates attach `{{ext}}` or `{{format}}` directly, **not** `.{{ext}}`. For JSON/CSV
  endpoints the required path placeholder represents an empty suffix for JSON or `.csv`
  for CSV. Workout file paths use a dotted extension like `.zwo`, `.mrc`, `.erg` or
  `.fit`. `listEvents` uses path `format` and a separate query `ext` for embedded workout
  conversion. That query and the ZIP export's `ext` use undotted names.
- `oldest`/`newest` generally use local ISO dates. `listActivities` requires `oldest`;
  `createEvent` requires `upsertOnUid` even for a simple create. `findBestEfforts` requires
  at least one of `duration` (seconds) or `distance` (meters), though each is individually
  optional. Strava records can be empty stubs.
- Several arrays (e.g. `fields` and calendar `category`) use comma-separated values.
  `getActivities` declares an array in the path. Query serialization of `ActivityFilter`
  objects is unclear: omit advanced filters unless verified. For the three athlete
  curve endpoints only, `f1`, `f2`, `f3` are normalized to optional: the source marks
  them required but describes conditional comparisons.
- **Experimental multipart**: the six marked operations require a binary `file` part.
  All declare it under JSON; only three also list an empty multipart media type.
  The catalog retains original media types and sets `multipart: true`; an absent body
  `required` defaults to false in OpenAPI but does not make the file optional.
- Response shapes reflect documented success or default results. `getActivity` uses a
  default `oneOf`; empty response metadata does not rule out files or other content.
  Schemas show field types, not a guarantee every field is writable or sufficient.

## Offline update process

1. Supply a local, unmodified copy of the public JSON from the URL above. No credentials
   or athlete data are needed. With dependencies cached, set `CARGO_NET_OFFLINE=true`.
   Check the pin and generated files without writing:
   `cargo run --example refresh_catalog -- /path/to/openapi.json --check`.
2. For drift, compare the raw contracts before changing anything: review paths, methods,
   side effects, secrets, parameters, body and response types, and the exceptions above.
   Review each entry of `REVIEWED` in `examples/refresh_catalog.rs`; unreviewed IDs,
   duplicates, removals and changed methods stop generation. Block uncertain operations.
3. Only after review, update the raw SHA-256 in `examples/refresh_catalog.rs` and
   `src/catalog.rs` tests, adjust invariants and run
   `cargo run --example refresh_catalog -- /path/to/openapi.json`. Review the generated
   diff, rerun with `--check` and run `cargo test --all-targets`. Commit the compact
   catalog and coverage together, not the upstream document.

## Operations

| Operation ID | Access | Method | Path | Label |
| --- | --- | --- | --- | --- |
"#,
        operations.len(),
        count("read"),
        count("write"),
        count("blocked")
    );
    for (id, op) in operations {
        let field = |key: &str| op[key].as_str().context("Missing operation field");
        let experimental = if op["multipart"] == true {
            " (experimental multipart)"
        } else {
            ""
        };
        writeln!(
            report,
            "| `{id}` | {} | {} | `{}` | {}{experimental} |",
            field("access")?,
            field("method")?,
            field("path")?,
            field("label")?
        )?;
    }
    Ok(report)
}

// Every source operation needs an explicit (ID, method, access, local label) decision.
type Review = (&'static str, &'static str, &'static str, &'static str);
#[rustfmt::skip] // Keep one complete access decision per line for review.
const REVIEWED: &[Review] = &[
    ("applyCurrentPlanChanges", "PUT", "write", "Sync plan changes to calendar"),
    ("applyPlan", "POST", "write", "Apply plan to calendar"),
    ("calcDistanceEtc", "GET", "write", "Recalculate gear statistics"),
    ("checkMerge", "GET", "read", "Route similarity"),
    ("createCustomItem", "POST", "blocked", "Create custom item"),
    ("createEvent", "POST", "write", "Create calendar event or planned workout"),
    ("createFolder", "POST", "blocked", "Create library folder or plan"),
    ("createGear", "POST", "write", "Add gear or component"),
    ("createManualActivity", "POST", "write", "Log manual activity"),
    ("createMultipleEvents", "POST", "write", "Bulk calendar event creation or upsert"),
    ("createMultipleManualActivities", "POST", "write", "Bulk manual activity upsert"),
    ("createMultipleWorkouts", "POST", "write", "Bulk library workout creation"),
    ("createReminder", "POST", "write", "Add gear reminder"),
    ("createSettings", "POST", "write", "Create sport settings"),
    ("createWorkout", "POST", "write", "Add library workout"),
    ("deleteActivity", "DELETE", "write", "Remove activity"),
    ("deleteCustomItem", "DELETE", "write", "Remove custom item"),
    ("deleteEvent", "DELETE", "write", "Remove calendar event by ID"),
    ("deleteEvents", "DELETE", "blocked", "Delete calendar events by date range"),
    ("deleteEventsBulk", "PUT", "write", "Delete selected calendar events by ID"),
    ("deleteFolder", "DELETE", "blocked", "Delete folder and all workouts"),
    ("deleteGear", "DELETE", "write", "Remove gear or component"),
    ("deleteIntervals", "PUT", "write", "Remove selected activity intervals"),
    ("deleteMessage", "DELETE", "write", "Remove chat message"),
    ("deleteReminder", "DELETE", "write", "Remove gear reminder"),
    ("deleteSettings", "DELETE", "write", "Remove sport settings"),
    ("deleteTombstone", "DELETE", "write", "Remove activity tombstone"),
    ("deleteWorkout", "DELETE", "write", "Remove library workout by ID"),
    ("disconnectApp", "DELETE", "blocked", "Disconnect app authorization"),
    ("downloadActivitiesAsCSV", "GET", "read", "Activities CSV export"),
    ("downloadActivityFile", "GET", "read", "Original activity file"),
    ("downloadActivityFitFile", "GET", "read", "Generated activity FIT"),
    ("downloadActivityFitFiles", "POST", "write", "Activity FIT archive"),
    ("downloadActivityGpxFile", "GET", "read", "Generated activity GPX"),
    ("downloadWorkout", "POST", "write", "Convert workout for token holder"),
    ("downloadWorkoutForAthlete", "POST", "write", "Convert workout for athlete"),
    ("downloadWorkout_1", "GET", "read", "Planned workout file"),
    ("downloadWorkouts", "GET", "read", "Calendar workout ZIP archive"),
    ("duplicateEvents", "POST", "write", "Copy calendar events"),
    ("duplicateWorkouts", "POST", "write", "Copy plan workouts"),
    ("findBestEfforts", "GET", "read", "Best efforts (at least one of duration or distance required)"),
    ("getActivities", "GET", "read", "Activities by ID list"),
    ("getActivity", "GET", "read", "Activity with optional intervals"),
    ("getActivityHRCurve", "GET", "read", "Activity heart rate curve"),
    ("getActivityMap", "GET", "read", "Activity map and bounds"),
    ("getActivityPaceCurve", "GET", "read", "Activity pace curve"),
    ("getActivityPowerCurve", "GET", "read", "Activity power curve"),
    ("getActivityPowerSpikeModel", "GET", "read", "Power spike detection model"),
    ("getActivitySegments", "GET", "read", "Activity segments"),
    ("getActivityStreams", "GET", "read", "Activity data streams"),
    ("getActivityWeatherSummary", "GET", "read", "Activity weather summary"),
    ("getAthlete", "GET", "read", "Athlete with sport settings and custom items"),
    ("getAthleteConnections", "GET", "read", "Device and app connection status"),
    ("getAthleteMMPModel", "GET", "read", "Workout mean maximal power model"),
    ("getAthleteProfile", "GET", "read", "Athlete profile"),
    ("getAthleteRoute", "GET", "read", "Route details and optional path"),
    ("getAthleteSummary", "GET", "read", "Followed athlete summaries"),
    ("getAthleteTotals", "GET", "read", "Grouped activity and wellness statistics"),
    ("getAthleteTrainingPlan", "GET", "read", "Assigned training plan"),
    ("getCustomItem", "GET", "read", "Custom item details"),
    ("getForecast", "GET", "read", "Weather forecast"),
    ("getGapHistogram", "GET", "read", "Grade adjusted pace histogram"),
    ("getHRHistogram", "GET", "read", "Heart rate histogram"),
    ("getHRTrainingLoadModel", "GET", "read", "Heart rate training load model"),
    ("getIntervalStats", "GET", "read", "Statistics for activity segment"),
    ("getIntervals", "GET", "read", "Activity intervals and groups"),
    ("getPaceHistogram", "GET", "read", "Pace histogram"),
    ("getPowerHRCurve", "GET", "read", "Athlete power vs heart rate curve"),
    ("getPowerHistogram", "GET", "read", "Power histogram"),
    ("getPowerVsHR", "GET", "read", "Activity power vs heart rate"),
    ("getRecord", "GET", "read", "Daily wellness record"),
    ("getSFTAnalysis", "GET", "read", "Submaximal fatigue test analysis"),
    ("getSettings", "GET", "read", "Display settings by device class"),
    ("getSettings_1", "GET", "read", "Sport settings by ID or activity type"),
    ("getSharedEvent", "GET", "read", "Shared event or race details"),
    ("getTimeAtHR", "GET", "read", "Time at heart rate"),
    ("getWeatherConfig", "GET", "read", "Weather forecast preferences"),
    ("importWorkoutFile", "POST", "write", "Import workout file into library"),
    ("listActivities", "GET", "read", "Activities by date range"),
    ("listActivitiesAround", "GET", "read", "Activities near another activity"),
    ("listActivityHRCurves", "GET", "read", "Heart rate curves across activities"),
    ("listActivityMessages", "GET", "read", "Activity comments"),
    ("listActivityPaceCurves", "GET", "read", "Pace curves across activities"),
    ("listActivityPowerCurves", "GET", "read", "Power curves across activities"),
    ("listActivityPowerCurves_1", "GET", "read", "Power curves by activity stream"),
    ("listAthleteHRCurves", "GET", "read", "Athlete best heart rate curves"),
    ("listAthletePaceCurves", "GET", "read", "Athlete best pace curves"),
    ("listAthletePowerCurves", "GET", "read", "Athlete best power curves"),
    ("listAthleteRoutes", "GET", "read", "Routes with activity counts"),
    ("listAthletes", "GET", "blocked", "Followed or coached athletes"),
    ("listChats", "GET", "read", "Recent chats and groups"),
    ("listCustomItems", "GET", "read", "Custom charts and fields"),
    ("listEvents", "GET", "read", "Calendar events and planned workouts"),
    ("listFitnessModelEvents", "GET", "read", "Fitness model changes"),
    ("listFolderSharedWith", "GET", "blocked", "Folder sharing recipients"),
    ("listFolderWorkouts", "GET", "read", "Workouts in library folder"),
    ("listFolders", "GET", "read", "Library folders and plans"),
    ("listGear", "GET", "read", "Athlete gear and components"),
    ("listGroups", "GET", "read", "Athlete groups"),
    ("listMatchingActivities", "GET", "read", "Activities matching sport settings"),
    ("listMessages", "GET", "read", "Chat message history"),
    ("listPaceDistances", "GET", "read", "Pace curve distances"),
    ("listPaceDistancesForSport", "GET", "read", "Sport pace and best effort distances"),
    ("listSettings", "GET", "read", "Athlete sport settings"),
    ("listTags", "GET", "read", "Library workout tags"),
    ("listTags_1", "GET", "read", "Calendar event tags"),
    ("listTags_2", "GET", "read", "Activity tags"),
    ("listWellnessRecords", "GET", "read", "Wellness records by date range"),
    ("listWorkouts", "GET", "read", "All library workouts"),
    ("markEventAsDone", "POST", "write", "Log planned workout as manual activity"),
    ("replaceActivityFile", "POST", "write", "Replace activity file and reprocess"),
    ("replaceGear", "POST", "write", "Retire and replace gear component"),
    ("searchForActivities", "GET", "read", "Activity name or tag search summaries"),
    ("searchForActivitiesFull", "GET", "read", "Full activity name or tag search"),
    ("searchForFolders", "GET", "read", "Library folder and plan search"),
    ("searchForIntervals", "GET", "read", "Activity search by interval criteria"),
    ("sendActivityMessage", "POST", "write", "Post activity comment"),
    ("sendMessage", "POST", "blocked", "Send chat or coaching request"),
    ("shareFolderWithMe", "POST", "blocked", "Request library folder access"),
    ("showChat", "GET", "read", "Chat details"),
    ("showEvent", "GET", "read", "Calendar event or planned workout details"),
    ("showWorkout", "GET", "read", "Library workout details"),
    ("splitInterval", "PUT", "write", "Split activity interval"),
    ("updateActivity", "PUT", "write", "Edit activity"),
    ("updateActivityStreams", "PUT", "write", "Edit activity streams from JSON"),
    ("updateAthlete", "PUT", "blocked", "Modify athlete account"),
    ("updateAthletePlan", "PUT", "write", "Change assigned training plan"),
    ("updateAthletePlans", "PUT", "blocked", "Change plans for multiple athletes"),
    ("updateAthleteRoute", "PUT", "write", "Edit route"),
    ("updateChatBlocked", "PUT", "blocked", "Change chat access"),
    ("updateCustomItem", "PUT", "blocked", "Edit custom item and visibility"),
    ("updateCustomItemImage", "POST", "write", "Upload custom item image"),
    ("updateCustomItemIndexes", "PUT", "write", "Reorder custom items"),
    ("updateEvent", "PUT", "write", "Edit calendar event or planned workout"),
    ("updateEvents", "PUT", "blocked", "Change calendar event access by range"),
    ("updateFolder", "PUT", "blocked", "Edit library folder and visibility"),
    ("updateFolderSharedWith", "PUT", "blocked", "Change library sharing recipients"),
    ("updateGear", "PUT", "write", "Edit gear or component"),
    ("updateInterval", "PUT", "write", "Upsert activity interval"),
    ("updateIntervals", "PUT", "write", "Edit activity intervals"),
    ("updateLastSeenMessageId", "PUT", "write", "Mark chat messages seen"),
    ("updateMessage", "PUT", "blocked", "Edit chat message or answer"),
    ("updatePlanWorkouts", "PUT", "blocked", "Change plan workout visibility by range"),
    ("updateReminder", "PUT", "write", "Edit or snooze gear reminder"),
    ("updateSettings", "PUT", "write", "Edit sport settings"),
    ("updateSettingsMulti", "PUT", "write", "Edit multiple sport settings"),
    ("updateWeatherConfig", "PUT", "write", "Edit weather forecast preferences"),
    ("updateWellness", "PUT", "write", "Edit daily wellness by date"),
    ("updateWellnessBulk", "PUT", "write", "Bulk daily wellness update"),
    ("updateWellness_1", "PUT", "write", "Edit wellness by date in body"),
    ("updateWorkout", "PUT", "write", "Edit library workout"),
    ("uploadActivity", "POST", "write", "Import activity file"),
    ("uploadActivityStreamsCSV", "PUT", "write", "Import activity streams CSV"),
    ("uploadWellness", "POST", "write", "Import wellness CSV"),
];

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &[Review] = &[("example", "GET", "read", "Example")];

    fn fixture() -> Value {
        json!({
            "openapi": "3.0.1", "info": {"version": "v1.0.0"},
            "paths": {"/api/v1/foo/{id}": {"get": {
                "operationId": "example", "tags": ["Test"], "summary": "prose to drop",
                "parameters": [{"name": "id", "in": "path", "required": true,
                                "schema": {"type": "string"}, "description": "prose to drop"}],
                "responses": {
                    "200": {"description": "prose to drop", "content": {
                        "*/*": {"schema": {"$ref": "#/components/schemas/Foo"}}
                    }},
                    "401": {"description": "prose to drop"}
                }
            }}},
            "components": {"schemas": {"Foo": {
                "type": "object", "description": "prose to drop",
                "properties": {"description": {"type":"string"}}
            }}}
        })
    }

    #[test]
    fn deterministic_from_local_input_and_rejects_source_drift() -> Result<()> {
        let raw = serde_json::to_vec(&fixture())?;
        let pin = format!("{:x}", Sha256::digest(&raw));
        let first = build_catalog(&raw, &pin, EXAMPLE)?;
        let second = build_catalog(&raw, &pin, EXAMPLE)?;
        let text = render_catalog(&first)?;
        assert_eq!(text, render_catalog(&second)?);
        assert_eq!(serde_json::from_str::<Value>(&text)?, first);
        assert!(!text.contains("prose to drop"));
        let op = &first["operations"]["example"];
        assert_eq!(op["path"], "/foo/{id}");
        assert!(op["responses"].get("401").is_none());
        assert_eq!(
            first["schemas"]["Foo"]["properties"]["description"],
            json!({"type":"string"})
        );
        assert!(
            build_catalog(b"{}", &pin, EXAMPLE)
                .unwrap_err()
                .to_string()
                .contains("SHA-256")
        );
        Ok(())
    }

    #[test]
    fn duplicate_ids_and_unreviewed_changes_rejected_even_after_repinning() -> Result<()> {
        let mut spec = fixture();
        let raw = serde_json::to_vec(&spec)?;
        let pin = format!("{:x}", Sha256::digest(&raw));
        assert!(build_catalog(&raw, &pin, &[]).is_err());
        assert!(build_catalog(&raw, &pin, &[("example", "POST", "write", "Changed")]).is_err());
        spec["paths"]["/api/v1/other/{id}"] = spec["paths"]["/api/v1/foo/{id}"].clone();
        let raw = serde_json::to_vec(&spec)?;
        let pin = format!("{:x}", Sha256::digest(&raw));
        assert!(
            build_catalog(&raw, &pin, EXAMPLE)
                .unwrap_err()
                .to_string()
                .contains("duplicate")
        );
        Ok(())
    }

    #[test]
    fn reviewed_policy_and_generated_artifacts_match() -> Result<()> {
        let data = include_str!("../data/catalog.json");
        let catalog: Value = serde_json::from_str(data)?;
        assert_eq!(catalog["source"]["sha256"], SOURCE_SHA256);
        assert_eq!(
            catalog["operations"].as_object().unwrap().len(),
            REVIEWED.len()
        );
        for &(name, method, access, label) in REVIEWED {
            let op = &catalog["operations"][name];
            assert_eq!(op["method"], method);
            assert_eq!(op["access"], access);
            assert_eq!(op["label"], label);
        }
        assert_eq!(render_catalog(&catalog)?, data);
        assert_eq!(
            render_coverage(&catalog)?,
            include_str!("../docs/coverage.md")
        );
        Ok(())
    }
}
