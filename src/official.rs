//! Personal stdio adapter for the authenticated Intervals.icu connector.
//! Negotiation, discovery, continuations and approvals belong to the two peers.

mod legacy;
mod stateless;
#[cfg(test)]
mod tests;

use std::{
    io::{self, BufRead, BufReader, Read, Write},
    thread,
    time::Duration,
};

use anyhow::{Result, anyhow, ensure};
use reqwest::Client;
use rmcp::{
    model::ClientJsonRpcMessage,
    transport::{
        async_rw::DEFAULT_MAX_LINE_LENGTH,
        streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

const MAX_PENDING_POSTS: usize = 128;

pub async fn run(access_token: String) -> Result<()> {
    let (client, config) = settings(&access_token)?;
    relay(io::stdin(), io::stdout(), client, config, &access_token).await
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

// Blocking stdio must not run on Tokio's blocking pool: its shutdown waits for
// uncancellable pipe operations on desktop platforms. The stdio command owns
// the process; a stuck OS read or write can end with it, never delaying DELETE.
async fn relay(
    read: impl Read + Send + 'static,
    mut write: impl Write + Send + 'static,
    client: Client,
    config: StreamableHttpClientTransportConfig,
    token: &str,
) -> Result<()> {
    let (requests, mut input) = mpsc::channel(MAX_PENDING_POSTS);
    // Only the completion signal classifies EOF vs. a malformed frame. Don't
    // race it with a closed request queue while polling a network operation.
    let _keep_open = requests.clone();
    let (finished, eof) = oneshot::channel();
    thread::Builder::new().spawn(move || {
        let _ = finished.send(read_messages(read, &requests));
    })?;
    let (lines, mut replies) = mpsc::channel::<(String, oneshot::Sender<()>)>(1);
    thread::Builder::new().spawn(move || {
        while let Some((line, written)) = replies.blocking_recv() {
            if write.write_all(line.as_bytes()).is_err() || write.flush().is_err() {
                break;
            }
            let _ = written.send(());
        }
    })?;
    let output = Output { lines, token };
    let mut session = legacy::Session::new(&client, &config, &output);
    let result = tokio::select! {
        biased;
        done = eof => done.unwrap_or_else(|_| Err(transport_error())),
        _ = output.lines.closed() => Err(transport_error()),
        result = async {
            let first = input.recv().await.ok_or_else(transport_error)?;
            let init = if first["method"] == "initialize" {
                first
            } else {
                stateless::run(first, &mut input, &output, &client, &config).await?
            };
            session.run(init, &mut input).await
        } => result,
    };
    session.close().await;
    // Never print a dependency diagnostic or provider-supplied error body.
    result.map_err(|_| transport_error())
}

fn read_messages(read: impl Read, requests: &mpsc::Sender<Value>) -> Result<()> {
    let mut reader = BufReader::new(read);
    let mut line = Vec::new();
    loop {
        line.clear();
        let mut bounded = reader.by_ref().take(DEFAULT_MAX_LINE_LENGTH as u64 + 1);
        if bounded.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        ensure!(
            line.len() <= DEFAULT_MAX_LINE_LENGTH && line.ends_with(b"\n"),
            "invalid stdio frame"
        );
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let message = serde_json::from_slice::<Value>(&line)?;
        // Validate the envelope, but retain the wire value for legacy tasks.
        ClientJsonRpcMessage::deserialize(&message)?;
        // Waiting for queue space would also prevent observing EOF during a
        // stalled handshake. Refuse overload rather than lose a request.
        requests.try_send(message).map_err(|_| transport_error())?;
    }
}

struct Output<'a> {
    lines: mpsc::Sender<(String, oneshot::Sender<()>)>,
    token: &'a str,
}

impl Output<'_> {
    async fn send(&self, message: impl Serialize) -> Result<()> {
        let mut line = serde_json::to_string(&message)?;
        ensure!(
            !line.contains(self.token),
            "credential in provider response"
        );
        line.push('\n');
        let (written, flushed) = oneshot::channel();
        self.lines
            .send((line, written))
            .await
            .map_err(|_| transport_error())?;
        flushed.await.map_err(|_| transport_error())
    }
}

fn transport_error() -> anyhow::Error {
    anyhow!("official connector transport failed; verify pending changes before retrying")
}
