use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::{Value, json};

const ENDPOINT: &str = "https://mcp.intervals.icu/mcp";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OfficialTools {
    date: String,
    athlete: Vec<String>,
    coach: Vec<String>,
    optional: Vec<String>,
}

#[test]
fn official_guide_covers_every_reference_identifier_by_role_once() {
    let fixture = include_str!("fixtures/official-tools.json");
    let tools: OfficialTools = serde_json::from_str(fixture).unwrap();
    assert_eq!(tools.date, "2026-12-16");
    assert_eq!(tools.athlete.len(), 43);
    assert_eq!(tools.coach.len(), 23);
    assert_eq!(tools.optional, ["send_feedback"]);
    assert!(tools.athlete.iter().all(|name| !name.starts_with("coach_")));
    assert!(tools.coach.iter().all(|name| name.starts_with("coach_")));

    let mut names = BTreeSet::new();
    for name in tools
        .athlete
        .iter()
        .chain(&tools.coach)
        .chain(&tools.optional)
    {
        assert!(
            name.starts_with(|c: char| c.is_ascii_lowercase())
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
            "invalid identifier: {name}"
        );
        assert!(names.insert(name.as_str()), "duplicate identifier: {name}");
    }

    let guide = include_str!("../docs/official-connector.md");
    assert!(guide.contains(&tools.date));
    assert!(guide.contains(ENDPOINT));
    // Compare the official names column only: two local tools have matching names.
    let documented: Vec<_> = guide
        .lines()
        .filter(|row| row.starts_with("| ["))
        .flat_map(|row| row.split('|').nth(2).unwrap().trim().split(", "))
        .map(|name| name.trim_matches('`'))
        .collect();
    assert_eq!(documented.len(), names.len());
    assert_eq!(documented.into_iter().collect::<BTreeSet<_>>(), names);
}

#[test]
fn official_codex_cli_and_desktop_use_only_the_remote_url() {
    let sample = include_str!("../examples/clients/official-codex.toml");
    let config: Value = toml::from_str(sample).unwrap();
    assert_eq!(
        config,
        json!({"mcp_servers": {"intervals_official": {"url": ENDPOINT}}})
    );
}

#[test]
fn official_pi_uses_native_oauth_without_credentials() {
    let sample = include_str!("../examples/clients/official-pi.json");
    let config: Value = serde_json::from_str(sample).unwrap();
    assert_eq!(
        config,
        json!({
            "$schema": "https://pi.dev/schemas/mcp.schema.json",
            "mcpServers": {"intervals_official": {"url": ENDPOINT}}
        })
    );
}

#[test]
fn official_claude_code_uses_http_without_credentials() {
    let sample = include_str!("../examples/clients/official-claude-code.json");
    let config: Value = serde_json::from_str(sample).unwrap();
    assert_eq!(
        config,
        json!({
            "mcpServers": {"intervals_official": {"type": "http", "url": ENDPOINT}}
        })
    );
}
