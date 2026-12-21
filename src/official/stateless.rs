//! The SDK worker owns stateless headers, schema caching, streams and cancellation.

use std::time::Duration;

use anyhow::{Result, ensure};
use futures_util::{StreamExt, stream::FuturesUnordered};
use reqwest::Client;
use rmcp::{
    model::{ClientJsonRpcMessage, ProtocolVersion, ServerJsonRpcMessage, ServerResult},
    transport::{
        StreamableHttpClientTransport, Transport,
        streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde_json::{Value, json};
use tokio::{sync::mpsc, time::timeout};

use super::{MAX_PENDING_POSTS, Output, transport_error};

// rmcp consumes the first response as a handshake, dropping pre-result events
// and bypassing its tool-header cache. Bootstrap with a real, read-only probe
// when the host started directly with a stateless request. Do not copy tool
// arguments, confirmation state or progress tokens into this separate request.
async fn bootstrap(
    connector: &mut StreamableHttpClientTransport<Client>,
    first: &Value,
) -> Result<()> {
    let mut meta = first["params"]["_meta"].clone();
    let context = meta.as_object_mut().ok_or_else(transport_error)?;
    context.retain(|key, _| {
        matches!(
            key.as_str(),
            "io.modelcontextprotocol/protocolVersion"
                | "io.modelcontextprotocol/clientInfo"
                | "io.modelcontextprotocol/clientCapabilities"
        )
    });
    let id = if first["id"] == -1 { -2 } else { -1 };
    let discover =
        json!({"jsonrpc":"2.0", "id":id, "method":"server/discover", "params":{"_meta":meta}});
    connector.send(serde_json::from_value(discover)?).await?;
    let Some(ServerJsonRpcMessage::Response(response)) = connector.receive().await else {
        return Err(transport_error());
    };
    let ServerResult::DiscoverResult(result) = response.result else {
        return Err(transport_error());
    };
    ensure!(
        response.id.into_json_value() == id
            && result
                .supported_versions
                .contains(&ProtocolVersion::V_2026_07_28),
        "provider did not negotiate the requested version"
    );
    Ok(())
}

// A legacy `task` under the modern lifecycle would be dropped by the SDK,
// potentially turning a deferred call into an immediate action.
async fn check_request(message: &Value, output: &Output<'_>) -> Result<()> {
    if message.get("method").is_none() || message.get("id").is_none() {
        return Ok(());
    }
    let meta = &message["params"]["_meta"];
    if message["method"] == "initialize"
        || message["params"].get("task").is_some()
        || meta["io.modelcontextprotocol/protocolVersion"] != ProtocolVersion::V_2026_07_28.as_str()
        || !meta["io.modelcontextprotocol/clientCapabilities"].is_object()
    {
        output.send(json!({"jsonrpc":"2.0", "id":message["id"], "error":{
            "code":-32602, "message":"Stateless MCP requires 2026-07-28 metadata. For task parameters start with initialize."
        }})).await?;
        return Err(transport_error());
    }
    Ok(())
}

/// Returns a client-initiated fallback initialize, never one generated locally.
pub(super) async fn run(
    first: Value,
    input: &mut mpsc::Receiver<Value>,
    output: &Output<'_>,
    client: &Client,
    config: &StreamableHttpClientTransportConfig,
) -> Result<Value> {
    ensure!(
        first.get("method").is_some() && first.get("id").is_some(),
        "expected a request"
    );
    check_request(&first, output).await?;
    let mut connector = StreamableHttpClientTransport::with_client(client.clone(), config.clone());
    let mut discovery_only = first["method"] == "server/discover";
    if !discovery_only {
        timeout(Duration::from_secs(15), bootstrap(&mut connector, &first)).await??;
    }
    let mut posts = FuturesUnordered::new();
    let mut writes = FuturesUnordered::new();
    posts.push(connector.send(serde_json::from_value::<ClientJsonRpcMessage>(first)?));
    loop {
        tokio::select! {
            Some(outcome) = posts.next(), if !posts.is_empty() => outcome?,
            Some(outcome) = writes.next(), if !writes.is_empty() => outcome?,
            message = input.recv() => {
                let message = message.ok_or_else(transport_error)?;
                if discovery_only && message["method"] == "initialize" {
                    return Ok(message);
                }
                check_request(&message, output).await?;
                discovery_only &= message["method"] == "server/discover";
                ensure!(posts.len() < MAX_PENDING_POSTS, "too many pending requests");
                posts.push(connector.send(serde_json::from_value(message)?));
            }
            message = connector.receive(), if writes.is_empty() => {
                writes.push(output.send(message.ok_or_else(transport_error)?));
            }
        }
    }
}
