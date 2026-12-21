//! Offline discovery and trusted execution metadata for the reviewed API snapshot.

use std::sync::LazyLock;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

static CATALOG: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../data/catalog.json"))
        .expect("the embedded, reviewed catalog must be valid JSON")
});

/// Resolve an exact, case-sensitive operation ID, including blocked operations.
pub fn get_operation(operation_id: &str) -> Result<&'static Value> {
    CATALOG["operations"]
        .get(operation_id)
        .context("Unknown operation ID")
}

/// Return the operation with parameter, request body and response contracts.
pub fn describe_operation(operation_id: &str) -> Result<Value> {
    get_operation(operation_id).cloned()
}

/// Resolve a component name or local `$ref` without expanding recursive types.
pub fn describe_schema(name: &str) -> Result<Value> {
    let name = name.strip_prefix("#/components/schemas/").unwrap_or(name);
    CATALOG["schemas"]
        .get(name)
        .cloned()
        .context("Unknown schema name")
}

/// Match every search term against summary metadata, in operation ID order.
pub fn search_operations(query: &str, offset: usize, limit: usize) -> Result<Value> {
    ensure!((1..=50).contains(&limit), "limit must be between 1 and 50");
    let operations = CATALOG["operations"]
        .as_object()
        .context("Invalid catalog")?;
    let query = query.to_lowercase();
    let terms: Vec<_> = query.split_whitespace().collect();
    let fields = ["operationId", "method", "path", "access", "label"];
    let mut total = 0;
    let mut page = Vec::new();
    for op in operations.values() {
        let text = fields
            .iter()
            .map(|key| &op[*key])
            .chain(op["tags"].as_array().into_iter().flatten())
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        if !terms.iter().all(|word| text.contains(word)) {
            continue;
        }
        if total >= offset && page.len() < limit {
            let mut summary = json!({"tags": op["tags"]});
            for key in fields {
                summary[key] = op[key].clone();
            }
            if op["multipart"] == true {
                summary["multipart"] = json!(true);
            }
            page.push(summary);
        }
        total += 1;
    }
    Ok(json!({"operations": page, "total": total, "offset": offset, "limit": limit}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn pinned_snapshot_covers_all_operations_paths_and_schemas() {
        assert_eq!(
            CATALOG["source"],
            json!({
                "url": "https://intervals.icu/api/v1/docs",
                "sha256": "e42e866b5eb5da6469c9c442c8abdc48112e48e9d4afeaa6dd572ce74ea743d9",
                "openapi": "3.0.1", "version": "v1.0.0"
            })
        );
        let operations = CATALOG["operations"].as_object().unwrap();
        assert_eq!(operations.len(), 154);
        assert_eq!(CATALOG["schemas"].as_object().unwrap().len(), 126);
        let mut paths = BTreeSet::new();
        for (id, op) in operations {
            assert_eq!(op["operationId"], *id);
            assert_eq!(get_operation(id).unwrap(), op);
            assert!(matches!(
                op["method"].as_str().unwrap(),
                "GET" | "PUT" | "POST" | "DELETE"
            ));
            assert!(op["label"].is_string() && op["tags"][0].is_string());
            assert!(op["responses"]["200"].is_object() || op["responses"]["default"].is_object());
            let path = op["path"].as_str().unwrap();
            assert!(
                path.starts_with('/') && !path.starts_with("//") && !path.starts_with("/api/v1")
            );
            paths.insert(path);
            let mut params = BTreeSet::new();
            let mut path_params = BTreeSet::new();
            for param in op["parameters"].as_array().unwrap() {
                let name = param["name"].as_str().unwrap();
                let location = param["in"].as_str().unwrap();
                assert!(matches!(location, "path" | "query"));
                assert!(
                    params.insert((location, name)),
                    "duplicate parameter: {id} {name}"
                );
                assert!(param["schema"]["type"].is_string() && param["required"].is_boolean());
                if location == "path" {
                    assert_eq!(param["required"], true);
                    path_params.insert(name);
                }
            }
            let placeholders = path
                .split('{')
                .skip(1)
                .map(|s| s.split_once('}').unwrap().0)
                .collect();
            assert_eq!(path_params, placeholders, "{id}");
            if let Some(body) = op.get("requestBody") {
                assert!(body["required"].is_boolean());
                assert!(body["content"]["application/json"]["schema"].is_object());
            }
        }
        assert_eq!(paths.len(), 121);
    }

    #[test]
    fn all_refs_are_local_and_resolve_without_recursive_expansion() {
        fn check(node: &Value) {
            match node {
                Value::Object(map) => {
                    if let Some(reference) = map.get("$ref") {
                        let reference = reference.as_str().unwrap();
                        let name = reference.strip_prefix("#/components/schemas/").unwrap();
                        assert_eq!(
                            describe_schema(reference).unwrap(),
                            describe_schema(name).unwrap()
                        );
                    }
                    map.values().for_each(check);
                }
                Value::Array(values) => values.iter().for_each(check),
                _ => {}
            }
        }
        check(&CATALOG);
    }

    #[test]
    fn only_reviewed_gets_are_reads_and_access_management_is_blocked() {
        let mut blocked = BTreeSet::new();
        let mut reads = 0;
        let mut writes = 0;
        for (id, op) in CATALOG["operations"].as_object().unwrap() {
            match op["access"].as_str().unwrap() {
                "read" => {
                    assert_eq!(op["method"], "GET");
                    assert!(op.get("requestBody").is_none());
                    reads += 1;
                }
                "write" => {
                    if op["method"] == "GET" {
                        assert_eq!(id, "calcDistanceEtc");
                    }
                    writes += 1;
                }
                "blocked" => {
                    blocked.insert(id.as_str());
                }
                other => panic!("unknown access: {other}"),
            }
        }
        assert_eq!((reads, writes), (80, 56));
        assert_eq!(
            blocked,
            BTreeSet::from([
                "createCustomItem",
                "createFolder",
                "deleteEvents",
                "deleteFolder",
                "disconnectApp",
                "listAthletes",
                "listFolderSharedWith",
                "sendMessage",
                "shareFolderWithMe",
                "updateAthlete",
                "updateAthletePlans",
                "updateChatBlocked",
                "updateCustomItem",
                "updateEvents",
                "updateFolder",
                "updateFolderSharedWith",
                "updateMessage",
                "updatePlanWorkouts",
            ])
        );
        for id in [
            "getAthlete",
            "listActivities",
            "listChats",
            "listEvents",
            "listMessages",
            "listWellnessRecords",
            "listWorkouts",
            "showChat",
        ] {
            assert_eq!(get_operation(id).unwrap()["access"], "read");
        }
        for id in [
            "calcDistanceEtc",
            "createEvent",
            "updateEvent",
            "deleteEvent",
            "deleteMessage",
            "updateLastSeenMessageId",
            "updateWellness",
            "createWorkout",
        ] {
            assert_eq!(get_operation(id).unwrap()["access"], "write");
        }
    }

    #[test]
    fn file_parameters_are_explicit_despite_upstream_media_type_mismatch() {
        let mut files = BTreeSet::new();
        let mut listed_multipart = 0;
        for (id, op) in CATALOG["operations"].as_object().unwrap() {
            if op["multipart"] == true {
                files.insert(id.as_str());
                assert_eq!(op["access"], "write");
                let content = &op["requestBody"]["content"];
                listed_multipart += usize::from(content["multipart/form-data"].is_object());
                let schema = &content["application/json"]["schema"];
                assert_eq!(schema["required"], json!(["file"]));
                assert_eq!(
                    schema["properties"]["file"],
                    json!({"type":"string","format":"binary"})
                );
            }
        }
        assert_eq!(listed_multipart, 3);
        assert_eq!(
            files,
            BTreeSet::from([
                "uploadActivity",
                "uploadActivityStreamsCSV",
                "uploadWellness",
                "importWorkoutFile",
                "replaceActivityFile",
                "updateCustomItemImage"
            ])
        );
    }

    #[test]
    fn describe_operation_exposes_find_best_efforts_query_requirement() {
        let op = describe_operation("findBestEfforts").unwrap();
        assert!(
            op["label"]
                .as_str()
                .unwrap()
                .contains("at least one of duration or distance required")
        );
        let parameters = op["parameters"].as_array().unwrap();
        for name in ["duration", "distance"] {
            assert!(
                parameters
                    .iter()
                    .any(|p| p["in"] == "query" && p["name"] == name && p["required"] == false)
            );
        }
    }

    #[test]
    fn describe_operation_and_schema_preserve_request_and_response_details() {
        let op = describe_operation("createEvent").unwrap();
        assert_eq!(op["path"], "/athlete/{id}/events");
        assert_eq!(op["parameters"][1]["name"], "upsertOnUid");
        assert_eq!(op["parameters"][1]["required"], true);
        let schema = &op["requestBody"]["content"]["application/json"]["schema"];
        assert_eq!(schema["$ref"], "#/components/schemas/EventEx");
        let properties = &describe_schema("EventEx").unwrap()["properties"];
        assert_eq!(properties["description"], json!({"type":"string"}));
        assert_eq!(
            properties["workout"]["$ref"],
            "#/components/schemas/Workout"
        );
        assert!(
            properties["category"]["enum"]
                .as_array()
                .unwrap()
                .contains(&json!("WORKOUT"))
        );
        let body = &get_operation("updateWellnessBulk").unwrap()["requestBody"]["content"];
        assert_eq!(
            body["application/json"]["schema"],
            json!({"type":"array","items":{"$ref":"#/components/schemas/Wellness"}})
        );
        let activity =
            &get_operation("getActivity").unwrap()["responses"]["default"]["content"]["*/*"];
        assert_eq!(activity["schema"]["oneOf"].as_array().unwrap().len(), 3);
        assert_eq!(
            get_operation("listPaceDistances").unwrap()["parameters"],
            json!([])
        );
        assert_eq!(
            get_operation("listEvents").unwrap()["path"],
            "/athlete/{id}/events{format}"
        );
        assert_eq!(
            get_operation("listWellnessRecords").unwrap()["path"],
            "/athlete/{id}/wellness{ext}"
        );
        for metric in ["Power", "Pace", "HR"] {
            let op = get_operation(&format!("listAthlete{metric}Curves")).unwrap();
            for key in ["f1", "f2", "f3", "filters"] {
                assert!(
                    op["parameters"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|p| p["name"] == key && p["required"] == false)
                );
            }
        }
    }

    #[test]
    fn unknown_identifiers_fail_and_results_cannot_change_policy() {
        assert!(get_operation("unknown").is_err());
        assert!(describe_operation("getathlete").is_err());
        assert!(describe_schema("https://example.invalid/unknown").is_err());
        let mut copy = describe_operation("disconnectApp").unwrap();
        copy["access"] = json!("read");
        assert_eq!(get_operation("disconnectApp").unwrap()["access"], "blocked");
    }

    #[test]
    fn search_operations_filters_and_pages_without_duplicates() {
        let first = search_operations("", 0, 20).unwrap();
        assert_eq!(first["total"], 154);
        assert_eq!(first["operations"].as_array().unwrap().len(), 20);
        assert!(first["operations"][0].get("parameters").is_none());
        let mut ids = Vec::new();
        for offset in (0..154).step_by(50) {
            let page = search_operations("", offset, 50).unwrap();
            assert_eq!(page["offset"], offset);
            assert_eq!(page["limit"], 50);
            for op in page["operations"].as_array().unwrap() {
                ids.push(op["operationId"].as_str().unwrap().to_string());
            }
        }
        assert_eq!(ids.len(), 154);
        assert!(ids.is_sorted_by(|left, right| left < right));
        assert_eq!(
            search_operations("", usize::MAX, 1).unwrap()["operations"],
            json!([])
        );
        assert_eq!(
            search_operations("missing-operation", 0, 20).unwrap()["total"],
            0
        );
        let daily = search_operations("  WELLNESS read   {date}", 0, 20).unwrap();
        assert_eq!(daily["operations"][0]["operationId"], "getRecord");
        assert_eq!(
            search_operations("POST /events createEvent", 0, 20).unwrap()["total"],
            1
        );
        assert_eq!(search_operations("blocked", 0, 20).unwrap()["total"], 18);
        assert!(search_operations("", 0, 0).is_err());
        assert!(search_operations("", 0, 51).is_err());
    }
}
