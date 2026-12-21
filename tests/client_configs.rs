use serde_json::{Value, json};

const BINARY: &str = "/absolute/path/to/intervals-icu-mcp/target/release/intervals-icu-mcp";

fn stdio_with_env_reference() -> Value {
    json!({
        "type": "stdio",
        "command": BINARY,
        "env": {"INTERVALS_API_KEY": "${INTERVALS_API_KEY}"}
    })
}

#[test]
fn claude_code_stdio_uses_an_env_reference() {
    let config: Value = serde_json::from_str(include_str!("../examples/clients/claude-code.json"))
        .expect("Claude Code config must be valid JSON");
    assert_eq!(
        config,
        json!({"mcpServers": {"intervals": stdio_with_env_reference()}})
    );
}

#[test]
fn pi_native_stdio_uses_an_env_reference() {
    let config: Value = serde_json::from_str(include_str!("../examples/clients/pi.json"))
        .expect("Pi config must be valid JSON");
    assert_eq!(
        config,
        json!({
            "$schema": "https://pi.dev/schemas/mcp.schema.json",
            "mcpServers": {"intervals": stdio_with_env_reference()}
        })
    );
}

#[test]
fn codex_cli_and_desktop_use_env_vars_without_values() {
    let config: Value = toml::from_str(include_str!("../examples/clients/codex.toml"))
        .expect("Codex config must be valid TOML");
    assert_eq!(
        config,
        json!({
            "mcp_servers": {"intervals": {
                "command": BINARY,
                "env_vars": ["INTERVALS_API_KEY"]
            }}
        })
    );
}

#[test]
fn claude_desktop_uses_a_literal_placeholder() {
    let config: Value =
        serde_json::from_str(include_str!("../examples/clients/claude-desktop.json"))
            .expect("Claude Desktop config must be valid JSON");
    assert_eq!(
        config,
        json!({
            "mcpServers": {"intervals": {
                "command": BINARY,
                "env": {"INTERVALS_API_KEY": "REPLACE_IN_PRIVATE_CONFIG_ONLY"}
            }}
        })
    );
}
