//! Preserve the complete legacy wire objects. rmcp 3.7's typed responses omit
//! execution.taskSupport and its typed tools/call drops the task parameter.

use std::{collections::HashMap, sync::Arc, time::Duration};

use anyhow::{Result, bail, ensure};
use futures_util::{
    StreamExt,
    future::{AbortHandle, abortable},
    stream::FuturesUnordered,
};
use reqwest::{
    Client, Response, StatusCode,
    header::{ACCEPT, CONTENT_TYPE, HeaderName, HeaderValue},
};
use rmcp::{
    model::{ProtocolVersion, RequestId, ServerJsonRpcMessage},
    transport::{
        common::client_side_sse::BoxedSseResponse,
        common::http_header::{
            EVENT_STREAM_MIME_TYPE, HEADER_MCP_PROTOCOL_VERSION, HEADER_SESSION_ID, JSON_MIME_TYPE,
        },
        streamable_http_client::{
            StreamableHttpClient, StreamableHttpClientTransportConfig, StreamableHttpError,
        },
    },
};
use serde::Deserialize;
use serde_json::Value;
use sse_stream::{Sse, SseStream};
use tokio::{
    sync::{Semaphore, mpsc},
    time::{sleep, timeout},
};

use super::{MAX_PENDING_POSTS, Output, transport_error};

pub(super) struct Session<'a> {
    client: &'a Client,
    config: &'a StreamableHttpClientTransportConfig,
    output: &'a Output<'a>,
    id: Option<Arc<str>>,
    headers: HashMap<HeaderName, HeaderValue>,
}

impl<'a> Session<'a> {
    pub(super) fn new(
        client: &'a Client,
        config: &'a StreamableHttpClientTransportConfig,
        output: &'a Output<'a>,
    ) -> Self {
        Self {
            client,
            config,
            output,
            id: None,
            headers: HashMap::new(),
        }
    }

    pub(super) async fn close(&self) {
        if let Some(id) = &self.id {
            let delete = self.client.delete_session(
                self.config.uri.clone(),
                id.clone(),
                self.config.auth_header.clone(),
                self.headers.clone(),
            );
            let _ = timeout(Duration::from_secs(2), delete).await;
        }
    }

    pub(super) async fn run(
        &mut self,
        init: Value,
        input: &mut mpsc::Receiver<Value>,
    ) -> Result<()> {
        ensure!(request_id(&init)?.is_some(), "expected initialize request");
        let response = self.post(&init).await?;
        if let Some(id) = response.headers().get(HEADER_SESSION_ID) {
            self.id = Some(id.to_str()?.into());
        }
        let reply = self.response(response, &init["id"]).await?;
        if reply.get("error").is_some() {
            self.output.send(reply).await?;
            return Err(transport_error());
        }
        let version = reply["result"]["protocolVersion"]
            .as_str()
            .ok_or_else(transport_error)?;
        ensure!(
            ProtocolVersion::KNOWN_VERSIONS
                .iter()
                .any(|v| v.has_initialize() && v.as_str() == version),
            "unsupported protocol version"
        );
        self.headers.insert(
            HeaderName::from_bytes(HEADER_MCP_PROTOCOL_VERSION.as_bytes())?,
            HeaderValue::from_str(version)?,
        );
        self.output.send(reply).await?;
        let ready = input.recv().await.ok_or_else(transport_error)?;
        ensure!(
            ready["method"] == "notifications/initialized" && ready.get("id").is_none(),
            "expected initialized notification"
        );
        self.exchange(ready).await?;
        self.forward(input).await
    }

    async fn forward(&self, input: &mut mpsc::Receiver<Value>) -> Result<()> {
        let slots = Semaphore::new(self.config.max_concurrent_requests);
        let mut posts = FuturesUnordered::new();
        let mut pending = HashMap::<RequestId, AbortHandle>::new();
        let mut notifications = std::pin::pin!(self.events(None));
        loop {
            tokio::select! {
                result = &mut notifications => return result.map(|_| ()),
                Some((id, result)) = posts.next(), if !posts.is_empty() => {
                    if let Some(id) = id { pending.remove(&id); }
                    if let Ok(result) = result { result?; }
                }
                message = input.recv() => {
                    let message = message.ok_or_else(transport_error)?;
                    ensure!(posts.len() < MAX_PENDING_POSTS, "too many pending requests");
                    if message["method"] == "notifications/cancelled" {
                        let id = RequestId::deserialize(&message["params"]["requestId"])?;
                        if let Some(handle) = pending.get(&id) { handle.abort(); }
                    }
                    let id = request_id(&message)?;
                    // Control messages and replies to elicitation must bypass occupied slots.
                    let request = id.is_some();
                    let slots = &slots;
                    let (post, handle) = abortable(async move {
                        let _slot = if request { Some(slots.acquire().await?) } else { None };
                        self.exchange(message).await
                    });
                    if let Some(id) = &id {
                        ensure!(pending.insert(id.clone(), handle).is_none(), "duplicate request id");
                    }
                    posts.push(async move { (id, post.await) });
                }
            }
        }
    }

    async fn post(&self, message: &Value) -> Result<Response> {
        let mut request = self
            .client
            .post(self.config.uri.as_ref())
            .bearer_auth(
                self.config
                    .auth_header
                    .as_deref()
                    .ok_or_else(transport_error)?,
            )
            .header(ACCEPT, "application/json, text/event-stream");
        if let Some(id) = &self.id {
            request = request.header(HEADER_SESSION_ID, id.as_ref());
        }
        for (name, value) in &self.headers {
            request = request.header(name, value);
        }
        let response = request.json(message).send().await?;
        let status = response.status();
        ensure!(
            !status.is_redirection()
                && !matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN),
            "connector rejected request"
        );
        Ok(response)
    }

    async fn exchange(&self, message: Value) -> Result<()> {
        let response = self.post(&message).await?;
        if request_id(&message)?.is_some() {
            let reply = self.response(response, &message["id"]).await?;
            self.output.send(reply).await?;
        } else {
            ensure!(
                response.status().is_success(),
                "connector rejected notification or reply"
            );
        }
        Ok(())
    }

    async fn response(&self, response: Response, id: &Value) -> Result<Value> {
        let status = response.status();
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .ok_or_else(transport_error)?
            .to_str()?
            .split(';')
            .next();
        // Bound each POST body before decoding, including chunked SSE. The
        // long-lived GET stream uses the SDK's per-event limiter instead.
        let mut remaining = self.config.max_sse_event_size;
        let json = content_type == Some(JSON_MIME_TYPE);
        ensure!(
            json || status.is_success() && content_type == Some(EVENT_STREAM_MIME_TYPE),
            "unexpected connector response"
        );
        let mut chunks = response.bytes_stream().map(move |chunk| {
            let bytes = chunk.map_err(std::io::Error::other)?;
            remaining = remaining
                .checked_sub(bytes.len())
                .ok_or(std::io::ErrorKind::InvalidData)?;
            Ok::<_, std::io::Error>(bytes)
        });
        let reply = if json {
            let mut body = Vec::new();
            while let Some(bytes) = chunks.next().await {
                body.extend_from_slice(&bytes?);
            }
            let value = serde_json::from_slice(&body)?;
            ServerJsonRpcMessage::deserialize(&value)?;
            value
        } else {
            self.events(Some(SseStream::from_bytes_stream(chunks).boxed()))
                .await?
        };
        ensure!(
            reply["id"] == *id
                && (reply.get("error").is_some()
                    || status.is_success() && reply.get("result").is_some()),
            "unexpected JSON-RPC response"
        );
        Ok(reply)
    }

    // A POST stream ends with its response. A session GET remains open for
    // notifications. Resume either using GET only, never by repeating a POST.
    async fn events(&self, initial: Option<BoxedSseResponse>) -> Result<Value> {
        let request = initial.is_some();
        if !request && self.id.is_none() {
            return std::future::pending().await;
        }
        let mut events = match initial {
            Some(stream) => stream,
            None => match self.get_stream(None).await {
                Ok(stream) => stream,
                Err(StreamableHttpError::ServerDoesNotSupportSse) => {
                    return std::future::pending().await;
                }
                Err(error) => return Err(error.into()),
            },
        };
        let mut cursor = None;
        let mut delay = Duration::from_secs(1);
        loop {
            let previous = cursor.clone();
            while let Some(event) = events.next().await {
                let mut event = event?;
                if let Some(id) = event.id.take() {
                    cursor = (!id.is_empty()).then_some(id);
                }
                if let Some(ms) = event.retry {
                    delay = Duration::from_millis(ms.max(100));
                }
                if let Some(message) = event_message(event)? {
                    if request && message.get("method").is_none() {
                        return Ok(message);
                    }
                    self.output.send(message).await?;
                }
            }
            if request && (cursor.is_none() || cursor == previous) {
                bail!("response stream closed without a new resume cursor");
            }
            sleep(delay).await;
            events = self.get_stream(cursor.clone()).await?;
        }
    }

    async fn get_stream(
        &self,
        cursor: Option<String>,
    ) -> Result<BoxedSseResponse, StreamableHttpError<reqwest::Error>> {
        self.client
            .get_stream_with_max_sse_event_size(
                self.config.uri.clone(),
                self.id.clone(),
                cursor,
                self.config.auth_header.clone(),
                self.headers.clone(),
                self.config.max_sse_event_size,
            )
            .await
    }
}

fn request_id(message: &Value) -> Result<Option<RequestId>> {
    if message.get("method").is_some() && message.get("id").is_some() {
        return Ok(Some(RequestId::deserialize(&message["id"])?));
    }
    Ok(None)
}

fn event_message(event: Sse) -> Result<Option<Value>> {
    let Some(data) = event.data else {
        return Ok(None);
    };
    if data.trim().is_empty() || !matches!(event.event.as_deref(), None | Some("" | "message")) {
        return Ok(None);
    }
    let value = serde_json::from_str(&data)?;
    ServerJsonRpcMessage::deserialize(&value)?;
    Ok(Some(value))
}
