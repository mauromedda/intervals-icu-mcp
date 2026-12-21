//! Real SDK → stdio or authenticated Streamable HTTP → MCP router → Intervals client → local API.
use std::{sync::Mutex, time::Duration};

use axum::{
    body::Bytes,
    http::{Method, Uri},
    routing::post,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use rmcp::{RoleClient, model::CallToolResult, service::RunningService};

use super::*;
use crate::server::IntervalsServer;

const UPSTREAM: &str = "synthetic-upstream-token";
const CSV: &str = "id,restingHR\n2024-02-29,52\n";

fn dates() -> Value {
    json!({"oldest":"2024-02-29", "newest":"2024-03-01"})
}

fn activities() -> Value {
    json!([
        {"id":"a1", "type":"Ride", "moving_time":900, "distance":5000, "icu_training_load":20,
         "source":"GARMIN_CONNECT", "device_name":"Edge"},
        {"id":"a2", "type":"Run", "moving_time":600, "distance":2000}
    ])
}

fn wellness() -> Value {
    json!([
        {"id":"2024-02-29", "sleepSecs":27000, "restingHR":52, "hrv":null},
        {"id":"2024-03-01", "sleepSecs":28800, "restingHR":48, "hrv":37}
    ])
}

#[derive(Default)]
struct Api {
    requests: Vec<String>,
    events: Vec<Value>,
    create_response: Option<Response>,
}

async fn intervals(
    State(api): State<Arc<Mutex<Api>>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut api = api.lock().unwrap();
    api.requests.push(format!("{method} {uri}"));
    assert_eq!(headers[AUTHORIZATION], format!("Bearer {UPSTREAM}"));
    let json_body = || {
        assert_eq!(headers["content-type"], "application/json");
        serde_json::from_slice::<Value>(&body).unwrap()
    };
    let data = match (method, uri.path()) {
        (Method::GET, "/api/v1/athlete/0") => json!({
            "id":"i1", "timezone":"UTC", "locale":"en", "email":"private@example.invalid",
            "icu_api_key":"private-key"
        }),
        (Method::GET, "/api/v1/athlete/0/activities" | "/api/v1/athlete/0/activities/a1,a2") => {
            activities()
        }
        (Method::GET, "/api/v1/activity/a1") => {
            let mut activity = activities()[0].take();
            activity["nested"] = json!({"access_token":"private-key", "note":UPSTREAM});
            activity
        }
        (Method::GET, "/api/v1/activity/a1/best-efforts") => json!({}),
        (Method::GET, "/api/v1/activity/denied") => {
            return (StatusCode::FORBIDDEN, format!("private-key {UPSTREAM}")).into_response();
        }
        (Method::GET, "/api/v1/athlete/0/wellness") => wellness(),
        (Method::GET, "/api/v1/athlete/0/events") => json!(api.events),
        (Method::POST, "/api/v1/athlete/0/events") => {
            let mut event = json_body();
            assert!(event.get("id").is_none());
            event["id"] = json!(42);
            api.events.push(event.clone());
            if let Some(response) = api.create_response.take() {
                return response;
            }
            event
        }
        (Method::PUT, "/api/v1/athlete/0/events/42") => {
            let event = json_body();
            assert_eq!(event["id"], 42);
            api.events[0] = event.clone();
            event
        }
        (Method::DELETE, "/api/v1/athlete/0/events/42") => {
            assert!(body.is_empty());
            api.events.remove(0);
            return StatusCode::NO_CONTENT.into_response();
        }
        (Method::PUT, "/api/v1/athlete/0/wellness-bulk") => {
            assert_eq!(json_body(), wellness());
            return StatusCode::NO_CONTENT.into_response();
        }
        (Method::POST, "/api/v1/athlete/0/wellness") => {
            let boundary = headers["content-type"]
                .to_str()
                .unwrap()
                .strip_prefix("multipart/form-data; boundary=")
                .unwrap();
            let text = std::str::from_utf8(&body).unwrap();
            assert!(text.contains("name=\"file\"; filename=\"wellness.csv\""));
            assert!(text.ends_with(&format!("\r\n\r\n{CSV}\r\n--{boundary}--\r\n")));
            json!({"imported":1})
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    Json(data).into_response()
}

async fn start_api(app: Router) -> anyhow::Result<IntervalsServer> {
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let server = IntervalsServer::with_test_api(socket.local_addr()?.port(), UPSTREAM);
    tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    Ok(server)
}

async fn assert_oversized_stdio_result(
    app: Router,
    tool: &'static str,
    args: Value,
    hint: &str,
) -> anyhow::Result<()> {
    let server = start_api(app).await?;
    // Duplex streams use rmcp's default newline-delimited stdio codec on both ends.
    let (server_io, client_io) = tokio::io::duplex(64 * 1024);
    let (server, sdk) = tokio::join!(server.serve(server_io), ().serve(client_io));
    let (server, sdk) = (server?, sdk?);
    let params = CallToolRequestParams::new(tool).with_arguments(args.as_object().unwrap().clone());
    let result = tokio::time::timeout(Duration::from_secs(10), sdk.call_tool(params))
        .await
        .expect("default rmcp stdio receiver did not receive the tool result")?;
    assert_eq!(result.is_error, Some(true));
    assert!(result.structured_content.is_none());
    let text = &result.content[0].as_text().unwrap().text;
    assert!(text.len() < 256);
    assert!(text.contains("too large") && text.contains(hint), "{text}");
    sdk.cancel().await?;
    server.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn oversized_binary_download_returns_a_stdio_tool_error() -> anyhow::Result<()> {
    let app = Router::new().route(
        "/api/v1/activity/a1/file",
        get(|| async { vec![0u8; 6 * 1024 * 1024] }),
    );
    assert_oversized_stdio_result(
        app,
        "read_operation",
        json!({"operation_id":"downloadActivityFile", "path":{"id":"a1"}}),
        "narrow",
    )
    .await
}

#[tokio::test]
async fn oversized_escaped_write_result_warns_against_retry_over_stdio() -> anyhow::Result<()> {
    // 3 MiB of quotes become 6 MiB of structured JSON plus 12 MiB of escaped text.
    let app = Router::new().route(
        "/api/v1/athlete/0/events",
        post(|| async { "\"".repeat(3 * 1024 * 1024) }),
    );
    assert_oversized_stdio_result(
        app,
        "write_operation",
        json!({
            "operation_id":"createEvent", "query":{"upsertOnUid":false},
            "body":{"name":"test"}, "confirm":true
        }),
        "before retrying",
    )
    .await
}

struct Session {
    sdk: RunningService<RoleClient, ()>,
    api: Arc<Mutex<Api>>,
}

impl Session {
    async fn start() -> anyhow::Result<Self> {
        let api = Arc::new(Mutex::new(Api::default()));
        let app = Router::new().fallback(intervals).with_state(api.clone());
        let server = start_api(app).await?;
        let (http, url) = start_server(server, &LOCAL).await;
        assert_eq!(
            init(&http, &url).send().await?.status(),
            StatusCode::UNAUTHORIZED
        );
        let config =
            StreamableHttpClientTransportConfig::with_uri(format!("{url}/mcp")).auth_header(TOKEN);
        let sdk = ().serve(StreamableHttpClientTransport::with_client(http, config)).await?;
        Ok(Self { sdk, api })
    }

    async fn call(&self, tool: &'static str, args: Value) -> CallToolResult {
        let params =
            CallToolRequestParams::new(tool).with_arguments(args.as_object().unwrap().clone());
        let result = self.sdk.call_tool(params).await.unwrap();
        let wire = serde_json::to_string(&result).unwrap();
        for secret in [TOKEN, UPSTREAM, "private-key", "private@example.invalid"] {
            assert!(!wire.contains(secret), "{tool} leaked private data");
        }
        result
    }

    async fn success(&self, tool: &'static str, args: Value) -> Value {
        let result = self.call(tool, args).await;
        assert_eq!(result.is_error, Some(false), "{tool}: {:?}", result.content);
        let value = result.structured_content.unwrap();
        assert_eq!(result.content[0].as_text().unwrap().text, value.to_string());
        value
    }

    async fn error(&self, tool: &'static str, args: Value, hint: &str) {
        let result = self.call(tool, args).await;
        assert_eq!(result.is_error, Some(true), "{tool}");
        let text = &result.content[0].as_text().unwrap().text;
        assert!(text.contains(hint), "{tool}: {text}");
    }

    fn requests(&self) -> Vec<String> {
        self.api.lock().unwrap().requests.clone()
    }
}

#[tokio::test]
async fn oauth_checks_write_scope_per_call_on_the_same_server() -> anyhow::Result<()> {
    let api = Arc::new(Mutex::new(Api::default()));
    let server = start_api(Router::new().fallback(intervals).with_state(api.clone())).await?;
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let mut auth = config(socket.local_addr()?.port(), &OAUTH)?;
    let (key, header, _jwks_server) = auth::tests::serve_jwks(&mut auth).await?;
    let (http, url) = serve_http(socket, http_app(server, auth));
    let connect = async |scope: &str| -> anyhow::Result<Session> {
        let now = jsonwebtoken::get_current_timestamp();
        let claims = json!({
            "iss": OAUTH[0].1, "aud": OAUTH[2].1, "sub": OAUTH[3].1, "exp": now+60,
            "iat": now, "client_id": "sample", "scope": scope
        });
        let token = jsonwebtoken::encode(&header, &claims, &key)?;
        let config = StreamableHttpClientTransportConfig::with_uri(format!("{url}/mcp"))
            .custom_headers([(HOST, "mcp.example.org".parse()?)].into())
            .auth_header(token);
        let sdk = ()
            .serve(StreamableHttpClientTransport::with_client(
                http.clone(),
                config,
            ))
            .await?;
        Ok(Session {
            sdk,
            api: api.clone(),
        })
    };
    let reader = connect("intervals:read").await?;
    let tools = reader.sdk.list_all_tools().await?;
    assert_eq!(tools.len(), 11);
    assert!(tools.iter().any(|tool| tool.name == "write_operation"));
    assert_eq!(
        reader.success("get_athlete", json!({})).await["data"]["id"],
        "i1"
    );
    let create = json!({
        "operation_id":"createEvent", "query":{"upsertOnUid":false},
        "body":{"name":"test"}, "confirm":true
    });
    reader
        .error("write_operation", create.clone(), "intervals:write")
        .await;
    assert_eq!(reader.requests(), ["GET /api/v1/athlete/0"]);
    let writer = connect("intervals:read intervals:write").await?;
    let created = writer.success("write_operation", create.clone()).await;
    assert_eq!(created["data"]["id"], 42);
    reader
        .error("write_operation", create, "intervals:write")
        .await;
    assert_eq!(
        reader.requests(),
        [
            "GET /api/v1/athlete/0",
            "POST /api/v1/athlete/0/events?upsertOnUid=false"
        ]
    );
    writer.sdk.cancel().await?;
    reader.sdk.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn catalog_discovery_and_guard_failures_make_no_api_requests() -> anyhow::Result<()> {
    let session = Session::start().await?;
    assert_eq!(session.sdk.list_all_tools().await?.len(), 11);
    let page = session
        .success(
            "search_operations",
            json!({"query":"POST /events createEvent"}),
        )
        .await;
    let id = &page["operations"][0]["operationId"];
    assert_eq!(id, "createEvent");
    let details = session
        .success("describe_operation", json!({"operation_id":id}))
        .await;
    assert_eq!(details["access"], "write");
    let schema = &details["requestBody"]["content"]["application/json"]["schema"]["$ref"];
    let event = session
        .success("describe_schema", json!({"name":schema}))
        .await;
    assert_eq!(event["properties"]["description"]["type"], "string");

    let mut create =
        json!({"operation_id":id, "query":{"upsertOnUid":false}, "body":{"name":"test"}});
    session
        .error("write_operation", create.clone(), "confirm")
        .await;
    create["confirm"] = json!(false);
    session
        .error("write_operation", create, "confirm=true")
        .await;
    for id in ["listAthletes", "createEvent", "calcDistanceEtc"] {
        session
            .error("read_operation", json!({"operation_id":id}), "read access")
            .await;
    }
    for id in ["disconnectApp", "getAthlete"] {
        session
            .error(
                "write_operation",
                json!({"operation_id":id, "confirm":true}),
                "write access",
            )
            .await;
    }
    session
        .error(
            "read_operation",
            json!({"operation_id":"getAthlete", "path":{"id":"i2"}}),
            "athlete (0)",
        )
        .await;
    let cascade = json!({
        "operation_id":"deleteEvent", "path":{"eventId":42}, "query":{"others":true}, "confirm":true
    });
    session.error("write_operation", cascade, "Cascading").await;
    session
        .error(
            "write_operation",
            json!({"operation_id":id, "body":{"name":"test"}, "confirm":true}),
            "upsertOnUid",
        )
        .await;
    assert!(session.requests().is_empty());
    session.sdk.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn find_best_efforts_requires_duration_or_distance_before_sending() -> anyhow::Result<()> {
    let session = Session::start().await?;
    let args =
        |query: Value| json!({"operation_id":"findBestEfforts", "path":{"id":"a1"}, "query":query});
    for (query, hint) in [
        (json!({"stream":"watts"}), "duration or distance"),
        (json!({}), "stream"),
        (json!({"stream":"watts", "duration":null}), "duration"),
        (json!({"stream":"watts", "distance":null}), "distance"),
        (json!({"stream":"watts", "duration":""}), "duration"),
        (json!({"stream":"watts", "distance":""}), "distance"),
    ] {
        session.error("read_operation", args(query), hint).await;
    }
    assert!(session.requests().is_empty());
    for query in [
        json!({"stream":"watts", "duration":60}),
        json!({"stream":"watts", "distance":1000.5}),
        json!({"stream":"watts", "duration":60, "distance":1000.5}),
    ] {
        session.success("read_operation", args(query)).await;
    }
    assert_eq!(
        session.requests(),
        [
            "GET /api/v1/activity/a1/best-efforts?stream=watts&duration=60",
            "GET /api/v1/activity/a1/best-efforts?stream=watts&distance=1000.5",
            "GET /api/v1/activity/a1/best-efforts?stream=watts&duration=60&distance=1000.5",
        ]
    );
    session.sdk.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn read_tools_and_training_summary_use_the_catalog_and_sanitize_results() -> anyhow::Result<()>
{
    let session = Session::start().await?;
    let profile = session.success("get_athlete", json!({})).await;
    assert_eq!(
        profile["data"],
        json!({"id":"i1", "timezone":"UTC", "locale":"en"})
    );
    let list = session.success("list_activities", dates()).await;
    assert_eq!(list["data"], activities());
    let activity = session
        .success("get_activity", json!({"activity_id":"a1"}))
        .await;
    assert_eq!(activity["data"]["id"], "a1");
    assert_eq!(activity["data"]["nested"], json!({"note":"[REDACTED]"}));
    let ids = session
        .success(
            "read_operation",
            json!({
                "operation_id":"getActivities", "path":{"ids":["a1","a2"]},
                "query":{"intervals":false}
            }),
        )
        .await;
    assert_eq!(ids, list);
    assert_eq!(
        session.success("list_wellness", dates()).await["data"],
        wellness()
    );
    let summary = session.success("training_summary", dates()).await;
    assert_eq!(summary["days"], 2);
    assert_eq!(summary["activities"]["moving_seconds"]["total"], 1500.0);
    assert_eq!(summary["activities"]["distance_meters"]["total"], 7000.0);
    assert_eq!(summary["by_sport"]["Ride"]["training_load"]["total"], 20.0);
    assert_eq!(summary["activity_devices"]["Edge"], 1);
    assert_eq!(summary["wellness"]["sleep_seconds"]["mean"], 27900.0);
    assert_eq!(summary["wellness"]["resting_hr_bpm"]["mean"], 50.0);
    assert_eq!(summary["wellness"]["hrv"], json!({"mean":37.0,"samples":1}));
    session
        .error("get_activity", json!({"activity_id":"denied"}), "HTTP 403")
        .await;
    assert_eq!(
        session.requests(),
        [
            "GET /api/v1/athlete/0",
            "GET /api/v1/athlete/0/activities?oldest=2024-02-29&newest=2024-03-01",
            "GET /api/v1/activity/a1",
            "GET /api/v1/athlete/0/activities/a1,a2?intervals=false",
            "GET /api/v1/athlete/0/wellness?oldest=2024-02-29&newest=2024-03-01",
            "GET /api/v1/athlete/0/activities?oldest=2024-02-29&newest=2024-03-01&fields=type%2Cmoving_time%2Cdistance%2Cicu_training_load%2Csource%2Cdevice_name",
            "GET /api/v1/athlete/0/wellness?oldest=2024-02-29&newest=2024-03-01&fields=sleepSecs%2CrestingHR%2Chrv",
            "GET /api/v1/activity/denied",
        ]
    );
    session.sdk.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn unreadable_successful_create_warns_without_repeating_the_mutation() -> anyhow::Result<()> {
    for response in [
        (
            StatusCode::CREATED,
            [("content-type", "application/json")],
            "{private-key",
        )
            .into_response(),
        vec![0u8; 8 * 1024 * 1024 + 1].into_response(),
        ([("content-encoding", "gzip")], "private-key").into_response(),
        ([("content-type", "text/plain")], vec![0xff]).into_response(),
        UPSTREAM.into_response(),
    ] {
        let session = Session::start().await?;
        session.api.lock().unwrap().create_response = Some(response);
        let result = session
            .call(
                "write_operation",
                json!({
                    "operation_id":"createEvent", "query":{"upsertOnUid":false},
                    "body":{"name":"test"}, "confirm":true
                }),
            )
            .await;
        assert_eq!(
            session.requests(),
            ["POST /api/v1/athlete/0/events?upsertOnUid=false"]
        );
        assert_eq!(
            session.api.lock().unwrap().events,
            [json!({"id":42,"name":"test"})]
        );
        assert_eq!(result.is_error, Some(true));
        assert!(result.structured_content.is_none());
        let text = &result.content[0].as_text().unwrap().text;
        assert!(
            text.contains("may already") && text.contains("check Intervals.icu before retrying"),
            "{text}"
        );
        assert!(!text.contains("narrow"), "{text}");
        session.sdk.cancel().await?;
    }
    Ok(())
}

#[tokio::test]
async fn confirmed_create_update_and_delete_are_visible_to_list_events() -> anyhow::Result<()> {
    let session = Session::start().await?;
    let events = || session.success("list_events", dates());
    assert_eq!(events().await["data"], json!([]));
    let mut event =
        json!({"category":"NOTE", "start_date_local":"2024-02-29T08:00:00", "name":"Test"});
    let created = session
        .success(
            "write_operation",
            json!({
                "operation_id":"createEvent", "query":{"upsertOnUid":false},
                "body":event, "confirm":true
            }),
        )
        .await;
    event["id"] = json!(42);
    assert_eq!(created["data"], event);
    assert_eq!(events().await["data"], json!([event]));
    event["name"] = json!("Edited");
    let updated = session
        .success(
            "write_operation",
            json!({
                "operation_id":"updateEvent", "path":{"eventId":42}, "body":event, "confirm":true
            }),
        )
        .await;
    assert_eq!(updated["data"], event);
    assert_eq!(events().await["data"], json!([event]));
    let deleted = session
        .success(
            "write_operation",
            json!({
                "operation_id":"deleteEvent", "path":{"eventId":42}, "confirm":true
            }),
        )
        .await;
    assert_eq!(deleted, json!({"data":null}));
    assert_eq!(events().await["data"], json!([]));
    const LIST: &str = "GET /api/v1/athlete/0/events?oldest=2024-02-29&newest=2024-03-01";
    assert_eq!(
        session.requests(),
        [
            LIST,
            "POST /api/v1/athlete/0/events?upsertOnUid=false",
            LIST,
            "PUT /api/v1/athlete/0/events/42",
            LIST,
            "DELETE /api/v1/athlete/0/events/42",
            LIST,
        ]
    );
    session.sdk.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn array_and_file_writes_send_distinct_payloads() -> anyhow::Result<()> {
    let session = Session::start().await?;
    let bulk = session
        .success(
            "write_operation",
            json!({
                "operation_id":"updateWellnessBulk", "body":wellness(), "file":null, "confirm":true
            }),
        )
        .await;
    assert_eq!(bulk, json!({"data":null}));
    let upload = session
        .success(
            "write_operation",
            json!({
                "operation_id":"uploadWellness", "body":null, "confirm":true,
                "file":{"filename":"wellness.csv", "base64":STANDARD.encode(CSV)}
            }),
        )
        .await;
    assert_eq!(upload["data"]["imported"], 1);
    assert_eq!(
        session.requests(),
        [
            "PUT /api/v1/athlete/0/wellness-bulk",
            "POST /api/v1/athlete/0/wellness",
        ]
    );
    session.sdk.cancel().await?;
    Ok(())
}
