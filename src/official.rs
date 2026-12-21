//! Personal stdio adapter for the authenticated Intervals.icu connector.
//! Use the transports, not a second MCP service: negotiation, tool discovery,
//! continuations and interactive decisions belong to the two actual peers.

use std::time::Duration;

use anyhow::{Result, anyhow, ensure};
use futures_util::{StreamExt, stream::FuturesUnordered};
use reqwest::Client;
use rmcp::{
    RoleServer,
    transport::{
        StreamableHttpClientTransport, Transport, async_rw::AsyncRwTransport, stdio_pipes,
        streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use tokio::time::timeout;

#[cfg(test)]
mod tests;

// Bound local buffering independently of the SDK's HTTP concurrency limit.
const MAX_PENDING_POSTS: usize = 128;

pub async fn run(access_token: String) -> Result<()> {
    let (client, config) = settings(&access_token)?;
    let (read, write) = stdio_pipes();
    relay(
        AsyncRwTransport::new_server(read, write),
        StreamableHttpClientTransport::with_client(client, config),
        &access_token,
    )
    .await
}

fn settings(token: &str) -> Result<(Client, StreamableHttpClientTransportConfig)> {
    // RFC 6750 bearer credentials, without the scheme or any header whitespace.
    let unpadded = token.trim_end_matches('=');
    ensure!(
        !unpadded.is_empty()
            && unpadded
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~+/".contains(&b)),
        "invalid official connector grant"
    );
    let client = Client::builder()
        .https_only(!cfg!(test))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| anyhow!("cannot configure official connector transport"))?;
    // A session-expired POST may already have mutated data. Never replay it.
    let config = StreamableHttpClientTransportConfig::with_uri("https://mcp.intervals.icu/mcp")
        .auth_header(token)
        .reinit_on_expired_session(false);
    Ok((client, config))
}

async fn relay(
    mut stdio: impl Transport<RoleServer>,
    mut connector: StreamableHttpClientTransport<Client>,
    token: &str,
) -> Result<()> {
    let Some(first) = stdio.receive().await else {
        return Ok(());
    };
    // A send can wait for HTTP response headers. Keep reading both peers so
    // cancellations and responses to server requests can still get through.
    let mut posts = FuturesUnordered::new();
    posts.push(connector.send(first));
    let result = loop {
        tokio::select! {
            Some(outcome) = posts.next(), if !posts.is_empty() => {
                if outcome.is_err() {
                    break Err(transport_error());
                }
            }
            message = stdio.receive() => {
                let Some(message) = message else { break Ok(()) };
                // Disabling stdin at capacity would also hide EOF indefinitely
                // if all POSTs stall. Fail closed on overload instead.
                if posts.len() >= MAX_PENDING_POSTS {
                    break Err(transport_error());
                }
                posts.push(connector.send(message));
            }
            message = connector.receive() => {
                let Some(message) = message else { break Err(transport_error()) };
                // An upstream error body can itself contain an echoed credential.
                let credential_free = serde_json::to_string(&message)
                    .is_ok_and(|json| !json.contains(token));
                if !credential_free {
                    break Err(transport_error());
                }
                if stdio.send(message).await.is_err() {
                    break Err(anyhow!("official connector stdio write failed"));
                }
            }
        }
    };
    drop(posts);
    // Best-effort session DELETE. During a partial handshake the SDK worker
    // can still be waiting for input, so it must not block exit on EOF.
    let _ = timeout(Duration::from_secs(2), connector.close()).await;
    result
}

fn transport_error() -> anyhow::Error {
    anyhow!("official connector transport failed; verify pending changes before retrying")
}
