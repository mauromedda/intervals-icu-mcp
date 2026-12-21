//! One short-lived browser callback; never a public MCP or authorization server.
use std::{convert::Infallible, future::ready, net::Ipv4Addr, sync::OnceLock, time::Duration};

use anyhow::{Context, Result, anyhow};
use axum::{
    extract::Query,
    http::{Method, Request, StatusCode, header},
    response::IntoResponse,
};
use hyper::{server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use oauth2::{AuthorizationCode, CsrfToken};
use serde::Deserialize;
use subtle::ConstantTimeEq;
use tokio::{net::TcpListener, time::timeout};

use super::ISSUER;

pub(super) async fn bind() -> Result<TcpListener> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .context("Cannot listen for the local Connector callback")
}

#[derive(Deserialize)]
struct Callback {
    state: String,
    iss: String,
    code: Option<String>,
    error: Option<String>,
}

fn parse(
    request: &Request<hyper::body::Incoming>,
    host: &str,
    state: &CsrfToken,
) -> Option<Result<AuthorizationCode>> {
    let uri = request.uri();
    let mut hosts = request.headers().get_all(header::HOST).iter();
    if request.method() != Method::GET
        || uri.authority().is_some()
        || uri.path() != "/callback"
        || hosts.next()? != host
        || hosts.next().is_some()
    {
        return None;
    }
    // Struct deserialization rejects repeated fields, including duplicate state or iss.
    let Query(reply) = Query::<Callback>::try_from_uri(uri).ok()?;
    if reply.iss != ISSUER || !bool::from(reply.state.as_bytes().ct_eq(state.secret().as_bytes())) {
        return None;
    }
    match (reply.code, reply.error) {
        (Some(code), None) if !code.is_empty() && code.bytes().all(|c| c.is_ascii_graphic()) => {
            Some(Ok(AuthorizationCode::new(code)))
        }
        (None, Some(error)) if !error.is_empty() => {
            Some(Err(anyhow!("Connector sign-in was not approved")))
        }
        _ => None,
    }
}

pub(super) async fn receive(
    listener: TcpListener,
    state: &CsrfToken,
    wait: Duration,
) -> Result<AuthorizationCode> {
    let host = listener.local_addr()?.to_string();
    timeout(wait, async {
        loop {
            let (stream, _) = listener
                .accept()
                .await
                .context("Cannot accept the local Connector callback")?;
            let outcome = OnceLock::new();
            let service = service_fn(|request| {
                let (status, message) = match parse(&request, &host, state) {
                    Some(result) => {
                        let _ = outcome.set(result);
                        (
                            StatusCode::OK,
                            "Response received. Close this tab and check your terminal.",
                        )
                    }
                    None => (StatusCode::BAD_REQUEST, "Invalid login response."),
                };
                let headers = [
                    (header::CACHE_CONTROL, "no-store"),
                    (header::REFERRER_POLICY, "no-referrer"),
                ];
                ready(Ok::<_, Infallible>(
                    (status, headers, message).into_response(),
                ))
            });
            // No detached tasks: cap one HTTP/1 request at a time, including slow/invalid connections.
            let connection = http1::Builder::new()
                .keep_alive(false)
                .max_buf_size(16 * 1024)
                .serve_connection(TokioIo::new(stream), service);
            let _ = timeout(Duration::from_secs(3), connection).await;
            if let Some(result) = outcome.into_inner() {
                return result;
            }
        }
    })
    .await
    .context("Connector sign-in timed out; run intervals-icu-mcp login again")?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn browser() -> reqwest::Client {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap()
    }

    #[tokio::test]
    async fn only_the_bound_callback_can_complete_this_login() {
        let listener = bind().await.unwrap();
        let addr = listener.local_addr().unwrap();
        assert_eq!(addr.ip(), Ipv4Addr::LOCALHOST);
        let state = CsrfToken::new_random();
        let base = format!("http://{addr}/callback");
        let query = format!("state={}&iss={ISSUER}&code=secret-code", state.secret());
        let client = browser();
        let visits = async {
            for invalid in [
                client.get(format!("http://{addr}/?{query}")),
                client.post(format!("{base}?{query}")),
                client
                    .get(format!("{base}?{query}"))
                    .header("Host", "wrong.invalid"),
                client.get(format!("{base}?state=another&iss={ISSUER}&code=x")),
                client.get(format!("{base}?iss={ISSUER}&code=x")),
                client.get(format!("{base}?state={}&iss={ISSUER}", state.secret())),
                client.get(format!("{base}?state={}&code=x", state.secret())),
                client.get(format!(
                    "{base}?{}",
                    query.replace(ISSUER, "https://wrong.invalid")
                )),
                client.get(format!("{base}?{query}&state=x")),
                client.get(format!("{base}?{query}&code=y")),
                client.get(format!("{base}?{query}&iss={ISSUER}")),
                client.get(format!("{base}?{query}&error=denied")),
                client.get(format!("{base}?{}", query.replace("secret-code", ""))),
                client.get(format!("{base}?{query}%0A")),
            ] {
                let response = invalid.send().await.unwrap();
                assert!(response.status().is_client_error());
                assert!(!response.text().await.unwrap().contains("secret-code"));
            }
            let response = client.get(format!("{base}?{query}")).send().await.unwrap();
            assert!(response.status().is_success());
            assert_eq!(response.headers()["Cache-Control"], "no-store");
            assert_eq!(response.headers()["Referrer-Policy"], "no-referrer");
            let page = response.text().await.unwrap();
            assert!(!page.contains("secret-code") && !page.contains(state.secret()));
        };
        let (code, ()) = tokio::join!(receive(listener, &state, Duration::from_secs(5)), visits);
        assert_eq!(code.unwrap().secret(), "secret-code");
        assert!(client.get(base).send().await.is_err());
    }

    #[tokio::test]
    async fn denial_is_terminal_and_does_not_reflect_provider_text() {
        let listener = bind().await.unwrap();
        let state = CsrfToken::new_random();
        let url = format!(
            "http://{}/callback?state={}&iss={ISSUER}&error=access_denied&error_description=private",
            listener.local_addr().unwrap(),
            state.secret()
        );
        let (result, response) = tokio::join!(
            receive(listener, &state, Duration::from_secs(5)),
            browser().get(url).send()
        );
        let message = format!("{:?}", result.unwrap_err());
        assert!(!message.contains("private") && !message.contains(state.secret()));
        assert!(!response.unwrap().text().await.unwrap().contains("private"));
    }

    #[tokio::test]
    async fn deadline_also_closes_a_stalled_browser_connection() {
        let listener = bind().await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _stalled = tokio::net::TcpStream::connect(addr).await.unwrap();
        let error = receive(
            listener,
            &CsrfToken::new_random(),
            Duration::from_millis(50),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("timed out"));
        assert!(tokio::net::TcpStream::connect(addr).await.is_err());
    }
}
