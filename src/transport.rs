//! CLI and transport boundary. Strip bearer credentials before MCP dispatch.
mod auth;

use std::{net::Ipv4Addr, num::NonZeroU16, sync::Arc};

use anyhow::{Context, Result, anyhow, ensure};
use auth::{Access, Auth, METADATA, WRITE_SCOPE};
use axum::{
    Json, Router,
    extract::{Request, State},
    http::{
        HeaderMap, StatusCode,
        header::{AUTHORIZATION, HOST, ORIGIN, WWW_AUTHENTICATE},
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use clap::{Parser, Subcommand, ValueEnum};
use rmcp::{
    ServerHandler, ServiceExt,
    service::QuitReason,
    transport::{
        stdio,
        streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
        },
    },
};
use tokio::net::TcpListener;

use crate::{connector_login, official, server::IntervalsServer};

#[derive(Parser)]
#[command(
    name = "intervals-icu-mcp",
    version,
    about = "Intervals.icu MCP server",
    args_conflicts_with_subcommands = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    /// Local REST catalog or personal official Connector (stdio only; run login first).
    #[arg(long, value_enum, default_value_t = Backend::Local)]
    backend: Backend,
    /// Use stdio or, for the local backend, authenticated Streamable HTTP on 127.0.0.1.
    #[arg(long, value_enum, default_value_t = Transport::Stdio)]
    transport: Transport,
    /// Loopback port for HTTP only.
    #[arg(long, default_value = "8000")]
    port: NonZeroU16,
}

#[derive(Subcommand)]
enum Command {
    /// Sign in to the official Connector from a private terminal and save the grant in your OS keyring.
    Login,
    /// Clear the local Connector grant (does not revoke remote access).
    Logout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Backend {
    Local,
    Official,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Transport {
    Stdio,
    Http,
}

pub async fn run() -> Result<()> {
    let cli = Cli::parse();
    if let Some(command) = cli.command {
        return match command {
            Command::Login => connector_login::login().await,
            Command::Logout => connector_login::logout(),
        };
    }
    if cli.backend == Backend::Official {
        ensure!(
            cli.transport == Transport::Stdio,
            "the official backend supports stdio only; use --backend official --transport stdio"
        );
        let access_token = connector_login::access_token().await?;
        return official::run(access_token).await;
    }

    let server = IntervalsServer::new();
    match cli.transport {
        Transport::Stdio => {
            let service = server
                .serve(stdio())
                .await
                .map_err(|_| anyhow!("MCP stdio initialization failed"))?;
            if !matches!(
                service.waiting().await,
                Ok(QuitReason::Closed | QuitReason::Cancelled)
            ) {
                anyhow::bail!("MCP stdio service failed");
            }
        }
        Transport::Http => {
            let port = cli.port.get();
            let auth = Auth::from_env(port, |name| std::env::var_os(name))
                .context("invalid HTTP configuration")?;
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
                .await
                .context("cannot bind loopback HTTP listener")?;
            axum::serve(listener, http_app(server, auth))
                .await
                .context("HTTP listener failed")?;
        }
    }
    Ok(())
}

fn http_app(server: impl ServerHandler + Clone, auth: Auth) -> Router {
    // rmcp interprets an omitted port as a wildcard, even for HTTPS.
    let mut origin = auth.origin();
    if auth.resource.port().is_none() {
        origin.push_str(if auth.resource.scheme() == "https" {
            ":443"
        } else {
            ":80"
        });
    }
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_max_request_body_bytes(8 * 1024 * 1024)
        .with_allowed_hosts([auth.resource.authority()])
        .with_allowed_origins([origin]);
    let service = StreamableHttpService::new(
        move || Ok(server.clone()),
        Arc::new(LocalSessionManager::default()),
        config,
    );
    let mut router = Router::new().route_service("/mcp", service);
    if let Some(metadata) = auth.metadata() {
        router = router.route(METADATA, get(move || async move { Json(metadata) }));
    }
    router.layer(middleware::from_fn_with_state(Arc::new(auth), protect))
}

fn single_header(headers: &HeaderMap, name: axum::http::HeaderName) -> Option<&str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

async fn protect(State(auth): State<Arc<Auth>>, mut request: Request, next: Next) -> Response {
    // Enforce the exact public or loopback authority on discovery as well as /mcp.
    let headers = request.headers();
    let host = auth.resource.authority();
    if single_header(headers, HOST) != Some(host)
        || request
            .uri()
            .authority()
            .is_some_and(|a| a.as_str() != host)
    {
        return StatusCode::MISDIRECTED_REQUEST.into_response();
    }
    if headers.contains_key(ORIGIN)
        && single_header(headers, ORIGIN) != Some(auth.origin().as_str())
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    if request.uri().query().is_some() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    if request.uri().path() != METADATA {
        let token = single_header(headers, AUTHORIZATION)
            .and_then(|v| v.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("Bearer"));
        let result = match token {
            Some((_, token)) => auth.verify(token).await,
            None => Err(StatusCode::UNAUTHORIZED),
        };
        let access = match result {
            Ok(access) => access,
            Err(status) => {
                let challenge = auth.challenge(status, token.is_some());
                return (status, [(WWW_AUTHENTICATE, challenge)]).into_response();
            }
        };
        request.extensions_mut().insert(access);
    }
    request.headers_mut().remove(AUTHORIZATION);
    let response = next.run(request).await;
    // rmcp includes parser or body-reader details in these HTTP errors.
    let status = response.status();
    if status == StatusCode::UNSUPPORTED_MEDIA_TYPE || status.is_server_error() {
        return status.into_response();
    }
    response
}

pub(crate) fn require_write_scope(extensions: &rmcp::model::Extensions) -> Result<()> {
    // rmcp supplies HTTP request parts only for Streamable HTTP, not stdio.
    if let Some(request) = extensions.get::<axum::http::request::Parts>() {
        ensure!(
            request.extensions.get::<Access>() == Some(&Access::ReadWrite),
            "write_operation requires the {WRITE_SCOPE} OAuth scope"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    mod e2e;

    use super::*;
    use clap::error::ErrorKind;
    use reqwest::{Client, RequestBuilder};
    use rmcp::{
        RoleServer,
        model::{CallToolRequestParams, ServerCapabilities, ServerConfig},
        service::RequestContext,
        tool, tool_handler, tool_router,
        transport::{
            StreamableHttpClientTransport,
            streamable_http_client::StreamableHttpClientTransportConfig,
        },
    };
    use serde_json::{Value, json};

    #[test]
    fn cli_defaults_to_stdio_and_exposes_only_loopback_http() {
        let cli = Cli::try_parse_from(["intervals-icu-mcp"]).unwrap();
        assert_eq!(cli.backend, Backend::Local);
        assert!(cli.command.is_none());
        assert_eq!(cli.transport, Transport::Stdio);
        assert_eq!(cli.port.get(), 8000);
        let cli = Cli::try_parse_from(["mcp", "--transport", "http", "--port", "8888"]).unwrap();
        assert_eq!(cli.transport, Transport::Http);
        assert_eq!(cli.port.get(), 8888);
        for (flag, value) in [
            ("--transport", "sse"),
            ("--host", "0.0.0.0"),
            ("--port", "0"),
            ("--port", "65536"),
        ] {
            assert!(Cli::try_parse_from(["mcp", flag, value]).is_err());
        }
        for (flag, kind) in [
            ("--help", ErrorKind::DisplayHelp),
            ("--version", ErrorKind::DisplayVersion),
        ] {
            assert_eq!(
                Cli::try_parse_from(["mcp", flag]).err().unwrap().kind(),
                kind
            );
        }
    }

    #[test]
    fn login_and_logout_are_standalone_commands_not_server_modes() {
        for command in ["login", "logout"] {
            assert!(Cli::try_parse_from(["mcp", command]).is_ok());
            for (flag, value) in [
                ("--backend", "local"),
                ("--backend", "official"),
                ("--transport", "stdio"),
                ("--port", "8000"),
            ] {
                assert!(Cli::try_parse_from(["mcp", flag, value, command]).is_err());
                assert!(Cli::try_parse_from(["mcp", command, flag, value]).is_err());
            }
        }
        assert!(Cli::try_parse_from(["mcp", "--backend", "unknown"]).is_err());
    }

    const TOKEN: &str = "sample-transport-credential-for-tests-only";
    const LOCAL: [(&str, &str); 1] = [("INTERVALS_MCP_TOKEN", TOKEN)];
    const OAUTH: [(&str, &str); 4] = [
        ("INTERVALS_MCP_OAUTH_ISSUER", "https://identity.example.org"),
        (
            "INTERVALS_MCP_OAUTH_JWKS_URL",
            "https://identity.example.org/keys",
        ),
        (
            "INTERVALS_MCP_OAUTH_RESOURCE",
            "https://mcp.example.org/mcp",
        ),
        ("INTERVALS_MCP_OAUTH_OWNER_SUBJECT", "owner-123"),
    ];
    const INFO: &str = "/.well-known/oauth-protected-resource/mcp";
    const INIT: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#;

    #[derive(Clone)]
    struct Sample;

    #[tool_router]
    impl Sample {
        #[tool(description = "Sample tool")]
        fn sample(&self, context: RequestContext<RoleServer>) -> String {
            let request = context
                .extensions
                .get::<axum::http::request::Parts>()
                .unwrap();
            assert!(!request.headers.contains_key(AUTHORIZATION));
            "hello".to_owned()
        }
    }

    #[tool_handler]
    impl ServerHandler for Sample {
        fn get_info(&self) -> ServerConfig {
            ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
        }
    }

    fn config(port: u16, vars: &[(&str, &str)]) -> anyhow::Result<Auth> {
        Auth::from_env(port, |name| {
            vars.iter()
                .rev()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).into())
        })
    }

    #[test]
    fn invalid_config_fails_closed_without_disclosing_secrets() {
        let mut cases: Vec<Vec<(&str, &str)>> = vec![
            vec![],
            vec![OAUTH[0]],
            [LOCAL.as_slice(), &OAUTH].concat(),
            vec![LOCAL[0], OAUTH[0]],
        ];
        for token in [
            "",
            "short",
            "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
            "a bearer secret must have no whitespace",
        ] {
            cases.push(vec![("INTERVALS_MCP_TOKEN", token)]);
        }
        for upstream in ["INTERVALS_API_KEY", "INTERVALS_ACCESS_TOKEN"] {
            cases.push(vec![LOCAL[0], (upstream, TOKEN)]);
        }
        for (index, bad) in [
            (0, "http://identity.example.org"),
            (1, "http://identity.example.org/keys"),
            (1, "https://private@identity.example.org/keys"),
            (2, "https://*.example.org/mcp"),
            (2, "https://bad\".example.org/mcp"),
            (2, "https://mcp.example.org:0/mcp"),
            (2, "https://mcp.example.org/"),
            (2, "https://mcp.example.org/mcp?token=private"),
            (3, " "),
        ] {
            let mut vars = OAUTH;
            vars[index].1 = bad;
            cases.push(vars.to_vec());
        }
        for vars in cases {
            let error = config(8000, &vars)
                .err()
                .expect("configuration must be rejected");
            let message = format!("{error:?}");
            assert!(!message.contains(TOKEN) && !message.contains("private"));
        }
    }

    async fn start(vars: &[(&str, &str)]) -> (Client, String) {
        start_server(Sample, vars).await
    }

    async fn start_server(
        server: impl ServerHandler + Clone,
        vars: &[(&str, &str)],
    ) -> (Client, String) {
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let auth = config(socket.local_addr().unwrap().port(), vars).unwrap();
        serve_http(socket, http_app(server, auth))
    }

    fn serve_http(socket: TcpListener, app: Router) -> (Client, String) {
        let addr = socket.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let client = Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(8))
            .build()
            .unwrap();
        (client, format!("http://{addr}"))
    }

    fn init(client: &Client, url: &str) -> RequestBuilder {
        client
            .post(format!("{url}/mcp"))
            .header("Accept", "application/json, text/event-stream")
            .header("Content-Type", "application/json")
            .body(INIT)
    }

    #[tokio::test]
    async fn stateless_sdk_client_initializes_lists_and_calls() -> anyhow::Result<()> {
        let (http, url) = start(&LOCAL).await;
        let response = init(&http, &url).bearer_auth(TOKEN).send().await?;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(!response.headers().contains_key("Mcp-Session-Id"));
        let config =
            StreamableHttpClientTransportConfig::with_uri(format!("{url}/mcp")).auth_header(TOKEN);
        let client = ().serve(StreamableHttpClientTransport::with_client(http, config)).await?;
        assert_eq!(client.list_all_tools().await?[0].name, "sample");
        let result = client
            .call_tool(CallToolRequestParams::new("sample"))
            .await?;
        assert_eq!(result.content[0].as_text().unwrap().text, "hello");
        client.cancel().await?;
        Ok(())
    }

    #[tokio::test]
    async fn local_requires_one_bearer_header_and_exact_origin() -> anyhow::Result<()> {
        let (client, url) = start(&LOCAL).await;
        let post = || init(&client, &url);
        for request in [
            post(),
            post().bearer_auth("wrong"),
            post().basic_auth(TOKEN, None::<&str>),
            post().bearer_auth(TOKEN).bearer_auth("other"),
            client.get(format!("{url}/mcp")),
        ] {
            let response = request.send().await?;
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            assert_eq!(response.headers()["WWW-Authenticate"], "Bearer");
            assert!(!response.text().await?.contains(TOKEN));
        }
        assert!(
            client
                .get(format!("{url}/mcp?access_token={TOKEN}"))
                .send()
                .await?
                .status()
                .is_client_error()
        );
        assert_eq!(
            client.get(format!("{url}{INFO}")).send().await?.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            post()
                .bearer_auth(TOKEN)
                .header("Host", "wrong.test")
                .send()
                .await?
                .status(),
            StatusCode::MISDIRECTED_REQUEST
        );
        for origin in ["null", "https://other.example.org", "http://127.0.0.1:1"] {
            assert_eq!(
                post()
                    .bearer_auth(TOKEN)
                    .header("Origin", origin)
                    .send()
                    .await?
                    .status(),
                StatusCode::FORBIDDEN
            );
        }
        assert_eq!(
            post()
                .bearer_auth(TOKEN)
                .header("Origin", url.as_str())
                .send()
                .await?
                .status(),
            StatusCode::OK
        );
        Ok(())
    }

    #[tokio::test]
    async fn malformed_requests_do_not_return_internal_parser_errors() -> anyhow::Result<()> {
        let (client, url) = start(&LOCAL).await;
        let response = init(&client, &url)
            .bearer_auth(TOKEN)
            .body("{")
            .send()
            .await?;
        assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert!(response.bytes().await?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn http_body_size_is_bounded_before_json_parsing() -> anyhow::Result<()> {
        let (client, url) = start(&LOCAL).await;
        let post = || init(&client, &url).bearer_auth(TOKEN);
        let padded = " ".repeat(6 * 1024 * 1024) + INIT;
        assert_eq!(post().body(padded).send().await?.status(), StatusCode::OK);
        let oversized = vec![b'!'; 8 * 1024 * 1024 + 1];
        assert_eq!(
            post().body(oversized).send().await?.status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        Ok(())
    }

    #[tokio::test]
    async fn oauth_uses_matching_public_metadata_and_challenge() -> anyhow::Result<()> {
        let (client, url) = start(&OAUTH).await;
        let metadata = || client.get(format!("{url}{INFO}"));
        assert_eq!(
            metadata().send().await?.status(),
            StatusCode::MISDIRECTED_REQUEST
        );
        let host = "mcp.example.org";
        assert_eq!(
            metadata()
                .header("Host", host)
                .header("Origin", "https://other.example.org")
                .send()
                .await?
                .status(),
            StatusCode::FORBIDDEN
        );
        let info: Value = metadata().header("Host", host).send().await?.json().await?;
        assert_eq!(info["resource"], OAUTH[2].1);
        assert_eq!(info["authorization_servers"], json!([OAUTH[0].1]));
        assert_eq!(
            info["scopes_supported"],
            json!(["intervals:read", "intervals:write"])
        );
        assert_eq!(info["bearer_methods_supported"], json!(["header"]));
        assert!(!info.to_string().contains("owner-123"));
        let invalid = init(&client, &url)
            .header("Host", host)
            .bearer_auth(TOKEN)
            .send()
            .await?;
        assert_eq!(invalid.status(), StatusCode::UNAUTHORIZED);
        assert!(
            invalid.headers()["WWW-Authenticate"]
                .to_str()?
                .contains("error=\"invalid_token\"")
        );
        let response = init(&client, &url).header("Host", host).send().await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert!(
            response.headers()[WWW_AUTHENTICATE]
                .to_str()?
                .contains("scope=\"intervals:read\"")
        );
        assert!(
            !response.headers()["WWW-Authenticate"]
                .to_str()?
                .contains("error=")
        );
        assert!(
            response.headers()["WWW-Authenticate"]
                .to_str()?
                .contains(&format!("resource_metadata=\"https://{host}{INFO}\""))
        );
        Ok(())
    }
}
