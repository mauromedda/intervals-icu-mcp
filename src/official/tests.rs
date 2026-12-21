use std::{convert::Infallible, time::Duration};

use axum::{
    Json, Router,
    body::{Body, Bytes},
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use futures_util::stream;
use rmcp::transport::{StreamableHttpClientTransport, async_rw::AsyncRwTransport};
use serde_json::{Value, json};
use tokio::{
    io::{
        self, AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf,
    },
    net::TcpListener,
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};

const TOKEN: &str = "synthetic.connector-grant+only/==";
const VERSION: &str = "2025-11-25";
const SESSION: &str = "synthetic-session";

async fn bounded<T>(operation: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(5), operation)
        .await
        .expect("connector timed out")
}

struct Exchange {
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
    reply: oneshot::Sender<Response>,
}

impl Exchange {
    fn respond(self, reply: impl IntoResponse) {
        self.reply.send(reply.into_response()).unwrap();
    }

    fn sse(self) -> mpsc::UnboundedSender<Value> {
        let (tx, rx) = mpsc::unbounded_channel();
        let events = stream::unfold(rx, |mut rx| async move {
            let message = rx.recv().await?;
            Some((Ok::<_, Infallible>(format!("data: {message}\n\n")), rx))
        });
        self.respond((
            [("content-type", "text/event-stream")],
            Body::from_stream(events),
        ));
        tx
    }
}

// A real Streamable HTTP peer and newline-delimited stdio over an in-memory pipe.
// Each HTTP request waits for the test to check its exact contents and supply a reply.
struct Connector {
    input: WriteHalf<DuplexStream>,
    output: Lines<BufReader<ReadHalf<DuplexStream>>>,
    exchanges: mpsc::UnboundedReceiver<Exchange>,
    bridge: JoinHandle<anyhow::Result<()>>,
    server: JoinHandle<()>,
    session: bool,
}

impl Connector {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (client, mut config) = super::settings(TOKEN).unwrap();
        config.uri = format!("http://{}/mcp", listener.local_addr().unwrap()).into();
        let (tx, exchanges) = mpsc::unbounded_channel();
        let app = Router::new().fallback(
            move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
                let (reply, response) = oneshot::channel();
                tx.send(Exchange {
                    method,
                    uri,
                    headers,
                    body,
                    reply,
                })
                .unwrap();
                async { response.await.unwrap() }
            },
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (stdio, peer) = io::duplex(16 * 1024);
        let (read, write) = io::split(stdio);
        let (output, input) = io::split(peer);
        let bridge = tokio::spawn(super::relay(
            AsyncRwTransport::new_server(read, write),
            StreamableHttpClientTransport::with_client(client, config),
            TOKEN,
        ));
        Self {
            input,
            output: BufReader::new(output).lines(),
            exchanges,
            bridge,
            server,
            session: false,
        }
    }

    async fn http(&mut self, expected: Method) -> Exchange {
        let request = bounded(self.exchanges.recv()).await.unwrap();
        assert_eq!(request.uri, "/mcp");
        assert_eq!(request.method, expected);
        assert_eq!(request.headers["authorization"], format!("Bearer {TOKEN}"));
        assert_eq!(
            request
                .headers
                .get("mcp-session-id")
                .map(|v| v.to_str().unwrap()),
            self.session.then_some(SESSION)
        );
        if self.session {
            assert_eq!(request.headers["mcp-protocol-version"], VERSION);
        }
        request
    }

    async fn send(&mut self, message: &Value) {
        bounded(self.input.write_all(format!("{message}\n").as_bytes()))
            .await
            .unwrap();
    }

    async fn post(&mut self, message: Value) -> Exchange {
        self.send(&message).await;
        let exchange = self.http(Method::POST).await;
        assert_eq!(
            serde_json::from_slice::<Value>(&exchange.body).unwrap(),
            message
        );
        exchange
    }

    async fn expect(&mut self, expected: &Value) {
        let line = bounded(self.output.next_line()).await.unwrap().unwrap();
        assert!(!line.contains(TOKEN));
        assert_eq!(&serde_json::from_str::<Value>(&line).unwrap(), expected);
    }

    async fn rpc(&mut self, request: Value, result: Value) {
        let reply = json!({"jsonrpc":"2.0", "id":request["id"], "result":result});
        self.post(request).await.respond(Json(reply.clone()));
        self.expect(&reply).await;
    }

    async fn initialize(&mut self, capabilities: Value) -> Exchange {
        let request = json!({"jsonrpc":"2.0", "id":0, "method":"initialize", "params":{
            "protocolVersion":VERSION, "capabilities":capabilities, "clientInfo":{"name":"host","version":"2"}
        }});
        let reply = json!({"jsonrpc":"2.0", "id":0, "result":{
            "protocolVersion":VERSION, "capabilities":{"tools":{"listChanged":true}},
            "serverInfo":{"name":"mock-connector","version":"3"}, "instructions":"Provider instructions",
            "_meta":{"fixture/identity":42}
        }});
        self.post(request)
            .await
            .respond(([("mcp-session-id", SESSION)], Json(reply.clone())));
        self.expect(&reply).await;
        self.session = true;
        self.post(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await
            .respond(StatusCode::ACCEPTED);
        self.http(Method::GET).await
    }

    async fn finish(mut self, failed: bool) {
        if !failed {
            self.input.shutdown().await.unwrap();
        }
        if self.session {
            self.http(Method::DELETE)
                .await
                .respond(StatusCode::NO_CONTENT);
        }
        let result = bounded(self.bridge).await.unwrap();
        assert_eq!(result.is_err(), failed, "{result:?}");
        assert!(!format!("{result:?}").contains(TOKEN));
        assert!(
            self.exchanges.try_recv().is_err(),
            "unexpected extra HTTP request"
        );
        assert!(
            bounded(self.output.next_line()).await.unwrap().is_none(),
            "unexpected stdout"
        );
        self.server.abort();
    }
}

// Only names are from the inventory. Schemas, results and every account are synthetic.
fn tool(name: &str) -> Value {
    json!({
        "name":name, "title":format!("Fixture {name}"), "description":format!("Mock {name}"),
        "inputSchema":{"type":"object", "properties":{(name):{"type":"integer"}}, "required":[name]},
        "outputSchema":{"type":"object", "properties":{"tool":{"const":name}}},
        "annotations":{"readOnlyHint":false,"destructiveHint":true}, "_meta":{"fixture/name":name}
    })
}

fn call(id: usize, name: &str) -> Value {
    json!({"jsonrpc":"2.0", "id":id, "method":"tools/call", "params":{
        "name":name, "arguments":{(name):id}, "_meta":{"progressToken":"progress","fixture/tag":[name,id]}
    }})
}

fn confirmation() -> Value {
    json!({"method":"elicitation/create", "params":{
        "mode":"form", "message":"Proceed?",
        "requestedSchema":{
            "type":"object", "properties":{"confirm":{"type":"boolean"}}, "required":["confirm"]
        }
    }})
}

#[tokio::test]
async fn every_authorized_tool_is_discovered_and_called_once_across_pages() {
    let inventory: Value =
        serde_json::from_str(include_str!("../../tests/fixtures/official-tools.json")).unwrap();
    let tools: Vec<_> = ["athlete", "coach", "optional"]
        .iter()
        .flat_map(|role| inventory[role].as_array().unwrap())
        .map(|name| tool(name.as_str().unwrap()))
        .collect();
    assert_eq!(tools.len(), 67);
    let mut peer = Connector::start().await;
    peer.initialize(json!({}))
        .await
        .respond(StatusCode::METHOD_NOT_ALLOWED);
    let cursor = "opaque+cursor/=2";
    peer.rpc(
        json!({"jsonrpc":"2.0","id":"first","method":"tools/list","params":{}}),
        json!({"tools":tools[..43],"nextCursor":cursor,"_meta":{"fixture/page":1}}),
    )
    .await;
    peer.rpc(
        json!({"jsonrpc":"2.0","id":"more","method":"tools/list","params":{"cursor":cursor}}),
        json!({"tools":tools[43..],"_meta":{"fixture/page":2}}),
    )
    .await;
    for (i, tool) in tools.iter().enumerate() {
        let name = tool["name"].as_str().unwrap();
        let result = json!({
            "content":[{"type":"text","text":name},{"type":"image","mimeType":"image/png","data":"AA=="}],
            "structuredContent":{"tool":name,"number":i+1}, "isError":false, "_meta":{"fixture/receipt":name}
        });
        peer.rpc(call(i + 1, name), result).await;
    }
    peer.finish(false).await;
}

#[tokio::test]
async fn restricted_inventory_changes_and_json_rpc_errors_come_from_the_provider() {
    let mut peer = Connector::start().await;
    let changes = peer.initialize(json!({})).await.sse();
    for (id, name) in [(1, "get_readiness"), (2, "new_provider_tool")] {
        peer.rpc(
            json!({"jsonrpc":"2.0","id":id,"method":"tools/list","params":{}}),
            json!({"tools":[tool(name)]}),
        )
        .await;
        let changed = json!({"jsonrpc":"2.0","method":"notifications/tools/list_changed"});
        changes.send(changed.clone()).unwrap();
        peer.expect(&changed).await;
    }
    let error = json!({"jsonrpc":"2.0", "id":3, "error":{
        "code":-32602, "message":"Unavailable", "data":{"name":"coach_list_athletes"}
    }});
    peer.post(call(3, "coach_list_athletes"))
        .await
        .respond((StatusCode::BAD_REQUEST, Json(error.clone())));
    peer.expect(&error).await;
    peer.finish(false).await;
}

#[tokio::test]
async fn streamed_elicitation_relays_the_clients_decline_without_approving_or_repeating() {
    let mut peer = Connector::start().await;
    peer.initialize(json!({"elicitation":{"form":{}}}))
        .await
        .respond(StatusCode::METHOD_NOT_ALLOWED);
    let stream = peer.post(call(1, "schedule_workout")).await.sse();
    let progress = json!({"jsonrpc":"2.0","method":"notifications/progress","params":{
        "progressToken":"progress", "progress":0.5, "message":"Waiting for input"
    }});
    stream.send(progress.clone()).unwrap();
    peer.expect(&progress).await;
    let mut question = confirmation();
    question["jsonrpc"] = json!("2.0");
    question["id"] = json!("confirm");
    stream.send(question.clone()).unwrap();
    peer.expect(&question).await;
    peer.post(json!({"jsonrpc":"2.0","id":"confirm","result":{"action":"decline"}}))
        .await
        .respond(StatusCode::ACCEPTED);
    let denial = json!({"jsonrpc":"2.0", "id":1, "result":{
        "content":[{"type":"text","text":"Declined"}], "isError":true
    }});
    stream.send(denial.clone()).unwrap();
    peer.expect(&denial).await;
    peer.finish(false).await;
}

#[tokio::test]
async fn stateless_discovery_and_opaque_continuation_are_driven_by_the_client() {
    let mut peer = Connector::start().await;
    let version = "2026-07-28";
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion":version,
        "io.modelcontextprotocol/clientCapabilities":{"elicitation":{"form":{}}}
    });
    peer.rpc(
        json!({"jsonrpc":"2.0","id":1,"method":"server/discover","params":{"_meta":meta}}),
        json!({
            "resultType":"complete", "supportedVersions":[version],
            "capabilities":{"tools":{}}, "ttlMs":0, "cacheScope":"private"
        }),
    )
    .await;
    let mut request = call(2, "apply_calendar_changes");
    request["params"]["_meta"] = meta;
    let exchange = peer.post(request.clone()).await;
    assert_eq!(exchange.headers["mcp-protocol-version"], version);
    assert_eq!(exchange.headers["mcp-name"], "apply_calendar_changes");
    let state = "opaque:state/==";
    let reply = json!({"jsonrpc":"2.0","id":2,"result":{
        "resultType":"input_required", "requestState":state, "inputRequests":{"confirmation":confirmation()}
    }});
    exchange.respond(Json(reply.clone()));
    peer.expect(&reply).await;
    request["id"] = json!(3);
    request["params"]["requestState"] = json!(state);
    request["params"]["inputResponses"] = json!({"confirmation":{"action":"cancel"}});
    peer.rpc(
        request,
        json!({"resultType":"complete","content":[],"isError":true}),
    )
    .await;
    peer.finish(false).await;
}

#[tokio::test]
async fn cancellation_and_eof_interrupt_outstanding_posts() {
    let mut peer = Connector::start().await;
    peer.initialize(json!({}))
        .await
        .respond(StatusCode::METHOD_NOT_ALLOWED);
    let _pending = peer.post(call(1, "get_activity_streams")).await;
    peer.post(json!({
        "jsonrpc":"2.0", "method":"notifications/cancelled", "params":{"requestId":1,"reason":"stop"}
    })).await.respond(StatusCode::ACCEPTED);
    let _pending = peer.post(call(2, "get_totals")).await;
    peer.finish(false).await;
}

#[tokio::test]
async fn eof_still_closes_a_session_with_both_sdk_post_slots_and_queue_full() {
    let mut peer = Connector::start().await;
    peer.initialize(json!({}))
        .await
        .respond(StatusCode::METHOD_NOT_ALLOWED);
    let (_, config) = super::settings(TOKEN).unwrap();
    let mut stalled = Vec::new();
    for id in 1..=config.max_concurrent_requests {
        stalled.push(peer.post(call(id, "get_status")).await);
    }
    for id in 1..=config.channel_buffer_capacity {
        peer.send(&call(config.max_concurrent_requests + id, "get_status"))
            .await;
    }
    peer.finish(false).await;
}

#[tokio::test]
async fn redirects_auth_failures_and_ambiguous_writes_are_not_replayed_or_disclosed() {
    for status in [
        StatusCode::TEMPORARY_REDIRECT,
        StatusCode::UNAUTHORIZED,
        StatusCode::NOT_FOUND,
        StatusCode::BAD_GATEWAY,
        StatusCode::OK,
    ] {
        let mut peer = Connector::start().await;
        peer.initialize(json!({}))
            .await
            .respond(StatusCode::METHOD_NOT_ALLOWED);
        let request = peer.post(call(1, "delete_activity")).await;
        if status == StatusCode::OK {
            request.respond(Json(json!({"jsonrpc":"2.0", "id":1, "error":{
                "code":-32001, "message":"rejected", "data":TOKEN
            }})));
        } else {
            request.respond((status, [("location", "/redirected")], TOKEN));
        }
        peer.finish(true).await;
    }
}

#[test]
fn endpoint_and_credentials_are_not_client_configurable() {
    let (_, config) = super::settings(TOKEN).unwrap();
    assert_eq!(config.uri.as_ref(), "https://mcp.intervals.icu/mcp");
    assert!(config.custom_headers.is_empty());
    assert!(!config.reinit_on_expired_session);
    for invalid in ["", " ", "Bearer example", "abc\r\nheader: value", "=="] {
        assert!(super::settings(invalid).is_err());
    }
}

#[tokio::test]
async fn empty_stdio_needs_no_network_or_handshake() {
    Connector::start().await.finish(false).await;
}
