use std::{io, process::Stdio, time::Duration};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdout, Command},
    time::timeout,
};

fn binary() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_intervals-icu-mcp"));
    command.env_clear().kill_on_drop(true);
    // Windows may need SystemRoot to load side-by-side assemblies in the child.
    #[cfg(windows)]
    command.env(
        "SystemRoot",
        std::env::var_os("SystemRoot").expect("Windows SystemRoot is required"),
    );
    command
}

async fn bounded<T>(operation: impl Future<Output = io::Result<T>>) -> T {
    timeout(Duration::from_secs(10), operation)
        .await
        .expect("subprocess timed out")
        .unwrap()
}

#[tokio::test]
async fn cli_help_and_version_exit_without_starting_mcp() {
    let help = bounded(binary().arg("--help").output()).await;
    assert!(help.status.success() && help.stderr.is_empty());
    let text = String::from_utf8(help.stdout).unwrap();
    for flag in ["--transport", "stdio", "http", "--port"] {
        assert!(text.contains(flag), "{text}");
    }

    let version = bounded(binary().arg("--version").output()).await;
    assert!(version.status.success() && version.stderr.is_empty());
    assert_eq!(
        String::from_utf8(version.stdout).unwrap().trim(),
        concat!("intervals-icu-mcp ", env!("CARGO_PKG_VERSION"))
    );
}

#[tokio::test]
async fn cli_rejects_bad_flags_and_unauthenticated_http_on_stderr() {
    let bad = bounded(binary().arg("--unknown").output()).await;
    assert_eq!(bad.status.code(), Some(2));
    assert!(bad.stdout.is_empty());
    assert!(String::from_utf8(bad.stderr).unwrap().contains("--unknown"));

    let http = bounded(binary().args(["--transport", "http"]).output()).await;
    assert_eq!(http.status.code(), Some(1));
    assert!(http.stdout.is_empty());
    assert!(
        String::from_utf8(http.stderr)
            .unwrap()
            .contains("INTERVALS_MCP_TOKEN")
    );
}

#[tokio::test]
async fn startup_diagnostics_do_not_repeat_credentials_or_raw_input() {
    let private = "synthetic-private-input";
    let http = bounded(
        binary()
            .args(["--transport", "http"])
            .env("INTERVALS_MCP_TOKEN", private)
            .output(),
    )
    .await;
    assert_eq!(http.status.code(), Some(1));
    assert!(http.stdout.is_empty());
    let error = String::from_utf8(http.stderr).unwrap();
    assert!(error.contains("INTERVALS_MCP_TOKEN") && !error.contains(private));

    let mut child = binary()
        .args(["--transport", "stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    bounded(
        child
            .stdin
            .take()
            .unwrap()
            .write_all(format!("{private}\n").as_bytes()),
    )
    .await;
    let stdio = bounded(child.wait_with_output()).await;
    assert_eq!(stdio.status.code(), Some(1));
    assert!(stdio.stdout.is_empty());
    let error = String::from_utf8(stdio.stderr).unwrap();
    assert!(error.contains("stdio initialization failed") && !error.contains(private));
}

struct StdioServer {
    child: Child,
    stdout: BufReader<ChildStdout>,
    id: u32,
}

impl StdioServer {
    async fn start() -> Self {
        let mut child = binary()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut server = Self {
            child,
            stdout,
            id: 0,
        };
        let params = json!({
            "protocolVersion":"2025-11-25", "capabilities":{},
            "clientInfo":{"name":"stdio-test","version":"1"}
        });
        let init = server.request("initialize", params).await;
        let result = &init["result"];
        assert_eq!(result["protocolVersion"], "2025-11-25");
        assert_eq!(result["serverInfo"]["name"], "intervals-icu-mcp");
        assert_eq!(result["serverInfo"]["version"], env!("CARGO_PKG_VERSION"));
        assert!(result["capabilities"]["tools"].is_object());
        server
            .send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await;
        server
    }

    async fn send(&mut self, message: Value) {
        let stdin = self.child.stdin.as_mut().unwrap();
        bounded(stdin.write_all(format!("{message}\n").as_bytes())).await;
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        self.send(json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params}))
            .await;
        let mut line = String::new();
        bounded(self.stdout.read_line(&mut line)).await;
        assert!(
            line.ends_with('\n'),
            "expected a complete MCP response to {method}"
        );
        let reply: Value = serde_json::from_str(&line).expect("non-JSON output on stdout");
        assert_eq!(reply["jsonrpc"], "2.0");
        assert_eq!(reply["id"], self.id);
        assert_ne!(reply.get("result").is_some(), reply.get("error").is_some());
        reply
    }

    async fn call(&mut self, name: &str, arguments: Value) -> Value {
        let response = self
            .request("tools/call", json!({"name":name,"arguments":arguments}))
            .await;
        assert!(response["result"].is_object(), "{name}: {response}");
        response["result"].clone()
    }

    async fn finish(mut self) {
        drop(self.child.stdin.take());
        assert_eq!(
            bounded(self.stdout.read_line(&mut String::new())).await,
            0,
            "unexpected trailing stdout"
        );
        let output = bounded(self.child.wait_with_output()).await;
        assert!(output.status.success());
        assert!(
            output.stderr.is_empty(),
            "unexpected diagnostics for MCP requests"
        );
    }
}

fn tool_error(result: &Value, hint: &str) {
    assert_eq!(result["isError"], true, "{result}");
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.contains(hint), "{text}");
}

#[tokio::test]
async fn default_stdio_discovers_all_tools_and_calls_the_catalog() {
    let mut server = StdioServer::start().await;
    let list = server.request("tools/list", json!({})).await;
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 11);
    for tool in tools {
        assert_eq!(
            tool["annotations"]["readOnlyHint"],
            tool["name"] != "write_operation"
        );
    }
    let write = tools
        .iter()
        .find(|t| t["name"] == "write_operation")
        .unwrap();
    assert_eq!(write["annotations"]["destructiveHint"], true);
    assert_eq!(write["inputSchema"]["properties"]["confirm"]["const"], true);

    let found = server
        .call(
            "search_operations",
            json!({"query":"POST /events createEvent"}),
        )
        .await;
    assert_eq!(found["isError"], false);
    let id = &found["structuredContent"]["operations"][0]["operationId"];
    assert_eq!(id, "createEvent");
    let operation = server
        .call("describe_operation", json!({"operation_id":id}))
        .await;
    let details = &operation["structuredContent"];
    assert_eq!(details["access"], "write");
    let schema = &details["requestBody"]["content"]["application/json"]["schema"]["$ref"];
    let described = server.call("describe_schema", json!({"name":schema})).await;
    assert_eq!(
        described["structuredContent"]["properties"]["description"]["type"],
        "string"
    );

    let read = server
        .call("read_operation", json!({"operation_id":id}))
        .await;
    tool_error(&read, "read access");
    server.finish().await;
}

#[tokio::test]
async fn upstream_tools_report_missing_credentials_without_exiting() {
    let mut server = StdioServer::start().await;
    let dates = json!({"oldest":"2025-01-01", "newest":"2025-01-02"});
    for (name, args) in [
        ("get_athlete", json!({})),
        ("get_activity", json!({"activity_id":"example"})),
        ("list_activities", dates.clone()),
        ("list_events", dates.clone()),
        ("list_wellness", dates.clone()),
        ("training_summary", dates),
        ("read_operation", json!({"operation_id":"getAthlete"})),
    ] {
        tool_error(&server.call(name, args).await, "INTERVALS_API_KEY");
    }
    server.finish().await;
}

#[tokio::test]
async fn writes_require_approval_write_access_and_credentials() {
    let mut server = StdioServer::start().await;
    for (args, hint) in [
        (json!({"operation_id":"createEvent"}), "confirm"),
        (
            json!({"operation_id":"createEvent","confirm":"true"}),
            "boolean",
        ),
        (
            json!({"operation_id":"createEvent","confirm":false}),
            "confirm=true",
        ),
        (
            json!({"operation_id":"getAthlete","confirm":true}),
            "write access",
        ),
        (
            json!({"operation_id":"disconnectApp","confirm":true}),
            "write access",
        ),
        (
            json!({"operation_id":"createEvent","confirm":true}),
            "INTERVALS_API_KEY",
        ),
    ] {
        tool_error(&server.call("write_operation", args).await, hint);
    }
    server.finish().await;
}
