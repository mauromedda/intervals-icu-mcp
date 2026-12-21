use std::{convert::Infallible, time::Duration};

use axum::{
    Json, Router,
    body::{Body, Bytes},
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use futures_util::stream;
use serde_json::{Value, json};
use tokio::{
    io::{self, AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines},
    net::TcpListener,
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};
use tokio_util::io::SyncIoBridge;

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
    input: DuplexStream,
    output: Lines<BufReader<DuplexStream>>,
    exchanges: mpsc::UnboundedReceiver<Exchange>,
    bridge: JoinHandle<anyhow::Result<()>>,
    server: JoinHandle<()>,
    session: bool,
}

impl Connector {
    async fn start() -> Self {
        Self::with_body_limit(16 * 1024 * 1024).await
    }

    async fn with_body_limit(limit: usize) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (client, mut config) = super::settings(TOKEN).unwrap();
        config.uri = format!("http://{}/mcp", listener.local_addr().unwrap()).into();
        config.max_sse_event_size = limit;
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
        let (input, read) = io::duplex(16 * 1024);
        let (output, write) = io::duplex(16 * 1024);
        let bridge = tokio::spawn(super::relay(
            SyncIoBridge::new(read),
            SyncIoBridge::new(write),
            client,
            config,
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

    async fn handshake(&mut self, capabilities: Value) -> Exchange {
        let request = json!({"jsonrpc":"2.0", "id":0, "method":"initialize", "params":{
            "protocolVersion":VERSION, "capabilities":capabilities, "clientInfo":{"name":"host","version":"2"}
        }});
        let reply = json!({"jsonrpc":"2.0", "id":0, "result":{
            "protocolVersion":VERSION, "capabilities":{
                "tools":{"listChanged":true}, "tasks":{"requests":{"tools":{"call":{}}}}
            },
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
    }

    async fn initialize(&mut self, capabilities: Value) -> Exchange {
        self.handshake(capabilities)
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

#[tokio::test]
async fn legacy_tasks_keep_discovery_metadata_and_call_parameters() {
    let mut peer = Connector::start().await;
    peer.initialize(json!({"tasks":{"list":{},"cancel":{}}}))
        .await
        .respond(StatusCode::METHOD_NOT_ALLOWED);
    let mut entry = tool("get_status");
    entry["execution"] = json!({"taskSupport":"required"});
    peer.rpc(
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}),
        json!({"tools":[entry]}),
    )
    .await;
    let mut request = call(2, "get_status");
    request["params"]["task"] = json!({"ttl":120000});
    peer.rpc(
        request,
        json!({"task":{"taskId":"pending","status":"working","ttl":120000,
        "createdAt":"2026-01-01T10:00:00Z","lastUpdatedAt":"2026-01-01T10:00:00Z"}}),
    )
    .await;
    peer.finish(false).await;
}

fn modern_meta() -> Value {
    json!({"io.modelcontextprotocol/protocolVersion":"2026-07-28",
        "io.modelcontextprotocol/clientInfo":{"name":"host","version":"2"},
        "io.modelcontextprotocol/clientCapabilities":{"elicitation":{"form":{}}}})
}

impl Connector {
    async fn first_stateless_request(&mut self, message: Value) -> Exchange {
        self.send(&message).await;
        let discover = self.http(Method::POST).await;
        let probe: Value = serde_json::from_slice(&discover.body).unwrap();
        assert_eq!(probe["method"], "server/discover");
        assert_ne!(probe["id"], message["id"]);
        assert_eq!(probe["params"], json!({"_meta":modern_meta()}));
        discover.respond(Json(json!({"jsonrpc":"2.0","id":probe["id"],"result":{
            "resultType":"complete", "supportedVersions":["2026-07-28"],
            "capabilities":{"tools":{}}, "ttlMs":0, "cacheScope":"private"
        }})));
        let request = self.http(Method::POST).await;
        assert_eq!(
            serde_json::from_slice::<Value>(&request.body).unwrap(),
            message
        );
        request
    }
}

#[tokio::test]
async fn stateless_first_listing_forwards_sse_and_populates_the_sdk_header_cache() {
    let mut peer = Connector::start().await;
    let mut meta = modern_meta();
    meta["progressToken"] = json!("listing");
    let events = peer
        .first_stateless_request(json!({"jsonrpc":"2.0","id":1,
        "method":"tools/list", "params":{"_meta":meta}}))
        .await
        .sse();
    let progress = json!({"jsonrpc":"2.0","method":"notifications/progress",
        "params":{"progressToken":"listing", "progress":0.5}});
    events.send(progress.clone()).unwrap();
    peer.expect(&progress).await;
    let mut entry = tool("get_status");
    entry["inputSchema"]["properties"]["get_status"]["x-mcp-header"] = json!("status");
    let list = json!({"jsonrpc":"2.0","id":1,"result":{"resultType":"complete",
        "tools":[entry], "ttlMs":0, "cacheScope":"private"}});
    events.send(list.clone()).unwrap();
    peer.expect(&list).await;
    let mut call = call(2, "get_status");
    call["params"]["_meta"] = modern_meta();
    let post = peer.post(call).await;
    assert_eq!(post.headers["mcp-param-status"], "2");
    let reply = json!({"jsonrpc":"2.0","id":2,"result":{"resultType":"complete","content":[]}});
    post.respond(Json(reply.clone()));
    peer.expect(&reply).await;
    peer.finish(false).await;
}

#[tokio::test]
async fn stateless_first_subscription_allows_other_requests_while_open() {
    let mut peer = Connector::start().await;
    let filter = json!({"toolsListChanged":true});
    let events = peer
        .first_stateless_request(json!({"jsonrpc":"2.0","id":1,
        "method":"subscriptions/listen", "params":{"_meta":modern_meta(),"notifications":filter}}))
        .await
        .sse();
    let ack = json!({"jsonrpc":"2.0","method":"notifications/subscriptions/acknowledged",
        "params":{"notifications":filter}});
    events.send(ack.clone()).unwrap();
    peer.expect(&ack).await;
    peer.rpc(
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{"_meta":modern_meta()}}),
        json!({"resultType":"complete","tools":[],"ttlMs":0,"cacheScope":"private"}),
    )
    .await;
    peer.finish(false).await;
}

#[tokio::test]
async fn unread_large_reply_does_not_obstruct_cancellation_or_eof_cleanup() {
    let mut peer = Connector::start().await;
    peer.initialize(json!({}))
        .await
        .respond(StatusCode::METHOD_NOT_ALLOWED);
    let _outstanding = peer.post(call(1, "get_totals")).await;
    peer.post(call(2, "get_activity_streams")).await.respond(Json(json!({
        "jsonrpc":"2.0", "id":2, "result":{"content":[{"type":"text","text":"x".repeat(1024 * 1024)}]}
    })));
    assert!(
        !bounded(peer.output.get_mut().fill_buf())
            .await
            .unwrap()
            .is_empty()
    );
    peer.post(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}}))
        .await
        .respond(StatusCode::ACCEPTED);
    peer.input.shutdown().await.unwrap();
    peer.http(Method::DELETE)
        .await
        .respond(StatusCode::NO_CONTENT);
    bounded(peer.bridge).await.unwrap().unwrap();
    peer.server.abort();
}

#[tokio::test]
async fn desktop_auth_failure_exits_even_when_parent_keeps_stdin_open() {
    use std::process::Stdio;
    use tokio::process::Command;

    const CHILD: &str = "INTERVALS_TEST_DESKTOP_STDIO";
    if std::env::var_os(CHILD).is_some() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (client, mut config) = super::settings(TOKEN).unwrap();
        config.uri = format!("http://{}/mcp", listener.local_addr().unwrap()).into();
        let app = Router::new().fallback(|| async { StatusCode::UNAUTHORIZED });
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let result = super::relay(std::io::stdin(), std::io::stdout(), client, config, TOKEN).await;
        assert!(result.is_err());
        return;
    }
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "official::tests::desktop_auth_failure_exits_even_when_parent_keeps_stdin_open",
        ])
        .env(CHILD, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let request = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":VERSION,"clientInfo":{"name":"host","version":"2"},"capabilities":{}}});
    input
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    assert!(bounded(child.wait()).await.unwrap().success());
    drop(input);
}

#[tokio::test]
async fn rejected_probe_does_not_dispatch_the_pending_tool_call() {
    let mut peer = Connector::start().await;
    let mut request = call(1, "delete_activity");
    request["params"]["_meta"] = modern_meta();
    peer.send(&request).await;
    let probe = peer.http(Method::POST).await;
    let message: Value = serde_json::from_slice(&probe.body).unwrap();
    assert_eq!(message["method"], "server/discover");
    assert_eq!(message["params"], json!({"_meta":modern_meta()}));
    probe.respond(Json(json!({"jsonrpc":"2.0","id":message["id"],"result":{
        "resultType":"complete", "supportedVersions":[VERSION],
        "capabilities":{}, "ttlMs":0, "cacheScope":"private"
    }})));
    peer.finish(true).await;
}

#[tokio::test]
async fn initialization_error_is_delivered_before_termination() {
    let mut peer = Connector::start().await;
    let request = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":VERSION,"clientInfo":{"name":"host","version":"2"},"capabilities":{}}});
    let error = json!({"jsonrpc":"2.0","id":1,"error":{"code":-32602,"message":"unsupported"}});
    peer.post(request).await.respond(Json(error.clone()));
    peer.expect(&error).await;
    peer.finish(true).await;
}

#[tokio::test]
async fn incomplete_sse_with_an_event_id_resumes_by_get_never_reposting_the_call() {
    let mut peer = Connector::start().await;
    peer.initialize(json!({}))
        .await
        .respond(StatusCode::METHOD_NOT_ALLOWED);
    peer.post(call(1, "schedule_workout")).await.respond((
        [("content-type", "text/event-stream")],
        "id: cursor-1\ndata: \n\n",
    ));
    let resume = peer.http(Method::GET).await;
    assert_eq!(resume.headers["last-event-id"], "cursor-1");
    let reply = json!({"jsonrpc":"2.0","id":1,"result":{"content":[],"isError":true}});
    resume.sse().send(reply.clone()).unwrap();
    peer.expect(&reply).await;
    peer.finish(false).await;
}

#[tokio::test]
async fn legacy_post_limits_json_and_sse_before_decoding() {
    for content_type in ["application/json", "text/event-stream"] {
        let mut peer = Connector::with_body_limit(512).await;
        peer.initialize(json!({}))
            .await
            .respond(StatusCode::METHOD_NOT_ALLOWED);
        let reply = json!({"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"x".repeat(1024)}]}});
        let body = if content_type == "text/event-stream" {
            format!("data: {reply}\n\n")
        } else {
            reply.to_string()
        };
        peer.post(call(1, "get_activity_streams"))
            .await
            .respond(([("content-type", content_type)], body));
        peer.finish(true).await;
    }
}

#[tokio::test]
async fn missing_stateless_context_or_legacy_task_cannot_be_silently_dispatched() {
    for legacy_task in [false, true] {
        let mut peer = Connector::start().await;
        let mut request = call(1, "delete_activity");
        if legacy_task {
            request["params"]["_meta"] = modern_meta();
            request["params"]["task"] = json!({"ttl":120000});
        }
        peer.send(&request).await;
        peer.expect(&json!({"jsonrpc":"2.0","id":1,"error":{
            "code":-32602, "message":"Stateless MCP requires 2026-07-28 metadata. For task parameters start with initialize."
        }})).await;
        peer.finish(true).await;
    }
}

#[tokio::test]
async fn explicit_client_discovery_may_switch_to_a_lossless_legacy_handshake() {
    let mut peer = Connector::start().await;
    peer.rpc(
        json!({"jsonrpc":"2.0","id":1,"method":"server/discover","params":{"_meta":modern_meta()}}),
        json!({"resultType":"complete", "supportedVersions":[VERSION],
            "capabilities":{}, "ttlMs":0, "cacheScope":"private"}),
    )
    .await;
    peer.initialize(json!({"tasks":{"list":{}}}))
        .await
        .respond(StatusCode::METHOD_NOT_ALLOWED);
    peer.finish(false).await;
}

#[tokio::test]
async fn pipelined_input_cannot_mask_eof_during_a_stalled_initialized_post() {
    let mut peer = Connector::start().await;
    let _stalled = peer.handshake(json!({})).await;
    for id in 2..5 {
        peer.send(&json!({"jsonrpc":"2.0","id":id,"method":"tools/list","params":{}}))
            .await;
    }
    peer.finish(false).await;
}

async fn initializing_with_ping() -> (Connector, mpsc::UnboundedSender<Value>, Value, Value) {
    let mut peer = Connector::start().await;
    let request = json!({"jsonrpc":"2.0", "id":1, "method":"initialize", "params":{
        "protocolVersion":VERSION, "capabilities":{}, "clientInfo":{"name":"host","version":"2"}
    }});
    let result = json!({"jsonrpc":"2.0", "id":1, "result":{
        "protocolVersion":VERSION, "capabilities":{"tools":{}}, "serverInfo":{"name":"mock","version":"1"}
    }});
    let events = peer.post(request).await.sse();
    let ping = json!({"jsonrpc":"2.0", "id":"check", "method":"ping"});
    events.send(ping.clone()).unwrap();
    peer.expect(&ping).await;
    let pong = json!({"jsonrpc":"2.0", "id":"check", "result":{}});
    (peer, events, result, pong)
}

#[tokio::test]
async fn initialization_sse_provider_can_wait_for_client_ping_reply() {
    let (mut peer, events, result, pong) = initializing_with_ping().await;
    peer.post(pong).await.respond(StatusCode::ACCEPTED);
    peer.rpc(json!({"jsonrpc":"2.0","id":2,"method":"ping"}), json!({}))
        .await;
    events.send(result.clone()).unwrap();
    peer.expect(&result).await;
    peer.post(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .await
        .respond(StatusCode::ACCEPTED);
    peer.rpc(
        json!({"jsonrpc":"2.0","id":3,"method":"tools/list","params":{}}),
        json!({"tools":[]}),
    )
    .await;
    peer.finish(false).await;
}

#[tokio::test]
async fn initialization_result_and_ping_reply_can_cross_in_flight() {
    for result_first in [false, true] {
        let (mut peer, events, result, pong) = initializing_with_ping().await;
        if result_first {
            events.send(result.clone()).unwrap();
            peer.expect(&result).await;
        }
        let pending = peer.post(pong).await;
        if !result_first {
            events.send(result.clone()).unwrap();
            peer.expect(&result).await;
        }
        let ready = peer
            .post(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await;
        pending.respond(StatusCode::ACCEPTED);
        ready.respond(StatusCode::ACCEPTED);
        peer.finish(false).await;
    }
}

#[tokio::test]
async fn negotiated_client_ping_tracks_server_pings_until_initialized() {
    let (mut peer, events, result, pong) = initializing_with_ping().await;
    peer.post(pong).await.respond(StatusCode::ACCEPTED);
    events.send(result.clone()).unwrap();
    peer.expect(&result).await;

    let client_ping = peer
        .post(json!({"jsonrpc":"2.0","id":2,"method":"ping"}))
        .await;
    assert_eq!(client_ping.headers["mcp-protocol-version"], VERSION);
    let stream = client_ping.sse();
    for id in ["before", "crossing"] {
        let ping = json!({"jsonrpc":"2.0","id":id,"method":"ping"});
        stream.send(ping.clone()).unwrap();
        peer.expect(&ping).await;
    }
    peer.post(json!({"jsonrpc":"2.0","id":"before","result":{}}))
        .await
        .respond(StatusCode::ACCEPTED);
    let ready = peer
        .post(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .await;
    peer.post(json!({"jsonrpc":"2.0","id":"crossing","result":{}}))
        .await
        .respond(StatusCode::ACCEPTED);
    ready.respond(StatusCode::ACCEPTED);
    let reply = json!({"jsonrpc":"2.0","id":2,"result":{}});
    stream.send(reply.clone()).unwrap();
    peer.expect(&reply).await;
    peer.finish(false).await;
}

#[tokio::test]
async fn initialization_ping_does_not_open_the_gate_for_tool_calls() {
    let (mut peer, _events, _, _) = initializing_with_ping().await;
    peer.send(&call(2, "delete_activity")).await;
    peer.finish(true).await;
}

#[tokio::test]
async fn delayed_ping_reply_bypasses_the_initialized_gate_but_a_tool_call_does_not() {
    let (mut peer, events, result, pong) = initializing_with_ping().await;
    events.send(result.clone()).unwrap();
    peer.expect(&result).await;
    let ready = peer
        .post(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .await;
    let request = call(2, "get_status");
    peer.send(&request).await;
    let response = peer.post(pong).await;
    assert_eq!(response.headers["mcp-protocol-version"], VERSION);
    response.respond(StatusCode::ACCEPTED);
    ready.respond(StatusCode::ACCEPTED);
    let tool = peer.http(Method::POST).await;
    assert_eq!(
        serde_json::from_slice::<Value>(&tool.body).unwrap(),
        request
    );
    let reply = json!({"jsonrpc":"2.0","id":2,"result":{"content":[]}});
    tool.respond(Json(reply.clone()));
    peer.expect(&reply).await;
    peer.finish(false).await;
}

#[tokio::test]
async fn initialization_does_not_forward_unrelated_replies_as_pongs() {
    let (mut peer, _events, _, _) = initializing_with_ping().await;
    peer.send(&json!({"jsonrpc":"2.0","id":"unrelated","result":{}}))
        .await;
    peer.finish(true).await;
}
