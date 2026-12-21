use std::{process::Stdio, time::Duration};

use rmcp::ServiceExt;
use tokio::{process::Command, time::timeout};

const CONNECTOR_TOKEN_ENV: &str = "INTERVALS_CONNECTOR_ACCESS_TOKEN";

fn binary() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_intervals-icu-mcp"));
    command.env_clear().kill_on_drop(true).stdin(Stdio::null());
    // Fail on an invalid override instead of reading a real keyring if startup is reordered.
    command.env(CONNECTOR_TOKEN_ENV, "");
    #[cfg(windows)]
    command.env("SystemRoot", std::env::var_os("SystemRoot").unwrap());
    command
}

async fn bounded<T>(operation: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(10), operation)
        .await
        .expect("connector CLI timed out")
}

async fn help(args: &[&str]) -> String {
    let output = bounded(binary().args(args).arg("--help").output())
        .await
        .unwrap();
    assert!(output.status.success() && output.stderr.is_empty());
    String::from_utf8(output.stdout).unwrap()
}

#[tokio::test]
async fn help_advertises_backends_and_account_commands() {
    let text = help(&[]).await;
    for option in ["--backend", "local", "official"] {
        assert!(text.contains(option), "missing {option} in --help");
    }
    for command in ["login", "logout"] {
        assert!(
            text.lines()
                .any(|line| line.split_whitespace().next() == Some(command)),
            "missing {command} command in --help"
        );
    }
}

#[tokio::test]
async fn login_help_exits_without_authentication() {
    let text = help(&["login"]).await;
    assert!(
        text.lines()
            .any(|line| line.starts_with("Usage:") && line.contains(" login"))
    );
}

#[tokio::test]
async fn explicit_local_backend_serves_the_offline_catalog_over_stdio() -> anyhow::Result<()> {
    bounded(async {
        let mut child = binary()
            .args(["--backend", "local"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let pipes = (child.stdout.take().unwrap(), child.stdin.take().unwrap());
        let client = ().serve(pipes).await?;
        let tools = client.list_all_tools().await?;
        assert!(tools.iter().any(|tool| tool.name == "search_operations"));
        client.cancel().await?;
        let output = child.wait_with_output().await?;
        assert!(output.status.success() && output.stderr.is_empty());
        Ok(())
    })
    .await
}

#[tokio::test]
async fn official_stdio_rejects_reused_credentials_without_echoing_them() {
    let private = "synthetic-reused-credential";
    let output = bounded(
        binary()
            .args(["--backend", "official"])
            .env(CONNECTOR_TOKEN_ENV, private)
            .env("INTERVALS_API_KEY", private)
            .output(),
    )
    .await
    .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains(CONNECTOR_TOKEN_ENV) && !error.contains(private));
}

#[tokio::test]
async fn official_http_is_rejected_before_authentication() {
    const MCP_TOKEN: &str = "synthetic-mcp-test-token-for-loopback-only";
    const REST_SECRET: &str = "synthetic-rest-test-credential";
    for credential in [
        None,
        Some("INTERVALS_API_KEY"),
        Some("INTERVALS_ACCESS_TOKEN"),
    ] {
        let mut command = binary();
        command.args(["--backend", "official", "--transport", "http"]);
        if let Some(name) = credential {
            command
                .env("INTERVALS_MCP_TOKEN", MCP_TOKEN)
                .env(name, REST_SECRET);
        }
        let output = bounded(command.output()).await.unwrap();
        assert!(output.status.code().is_some_and(|code| code != 0));
        assert!(output.stdout.is_empty());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(!error.contains(MCP_TOKEN) && !error.contains(REST_SECRET));
        let error = error.to_ascii_lowercase();
        assert!(
            error.contains("official") && error.contains("stdio"),
            "expected a stdio-only diagnostic for the official backend"
        );
        assert!(!error.contains("login") && !error.contains("intervals_mcp_token"));
    }
}
