//! OAuth for a single, pinned resource. Discovery verifies the provider; it never chooses a URL.
use std::{io::ErrorKind, time::Duration};

use anyhow::{Context, Result, anyhow, ensure};
use axum::body::{Body, to_bytes};
use oauth2::{
    AuthUrl, ClientId, CsrfToken, HttpRequest, HttpResponse, PkceCodeChallenge, RedirectUrl, Scope,
    TokenResponse, TokenUrl, basic::BasicClient,
};
use reqwest::{Client, Request, RequestBuilder, Url};
use serde_json::{Value, json};

use super::{Grant, ISSUER, LOGIN_REQUIRED, RESOURCE, SCOPE, callback, valid_client_id};

const AUTHORIZE: &str = "https://mcp.intervals.icu/authorize";
const TOKEN: &str = "https://mcp.intervals.icu/token";
const REGISTER: &str = "https://mcp.intervals.icu/register";

fn verify_metadata(resource: &Value, issuer: &Value, register: bool) -> Result<()> {
    let offers = |values: &Value, item: &str| {
        values
            .as_array()
            .is_some_and(|list| list.iter().any(|v| v == item))
    };
    ensure!(
        resource["resource"] == RESOURCE
            && resource["authorization_servers"] == json!([ISSUER])
            && offers(&resource["scopes_supported"], SCOPE)
            && offers(&resource["bearer_methods_supported"], "header")
            && issuer["issuer"] == ISSUER
            && offers(&issuer["protected_resources"], RESOURCE)
            && issuer["authorization_endpoint"] == AUTHORIZE
            && issuer["token_endpoint"] == TOKEN
            && (!register || issuer["registration_endpoint"] == REGISTER)
            && offers(&issuer["scopes_supported"], SCOPE)
            && offers(&issuer["response_types_supported"], "code")
            && offers(&issuer["response_modes_supported"], "query")
            && offers(&issuer["grant_types_supported"], "authorization_code")
            && offers(&issuer["grant_types_supported"], "refresh_token")
            && offers(&issuer["token_endpoint_auth_methods_supported"], "none")
            && offers(&issuer["code_challenge_methods_supported"], "S256")
            && issuer["authorization_response_iss_parameter_supported"] == true,
        "Official Connector OAuth metadata does not match the expected issuer, resource or capabilities"
    );
    Ok(())
}

pub(super) struct Provider {
    http: Client,
    #[cfg(test)]
    port: Option<u16>,
}

impl Provider {
    pub(super) fn new() -> Result<Self> {
        let http = Client::builder()
            .https_only(!cfg!(test))
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|_| anyhow!("Cannot initialize OAuth client"))?;
        Ok(Self {
            http,
            #[cfg(test)]
            port: None,
        })
    }

    // oauth2 5's optional reqwest backend targets reqwest 0.12. Use our existing 0.13 client
    // with the same redirect policy, timeout and body limit for all OAuth requests.
    async fn send(&self, request: reqwest::Result<Request>) -> std::io::Result<HttpResponse> {
        let request = request.map_err(|_| ErrorKind::InvalidInput)?;
        #[cfg(test)]
        let request = {
            let mut request = request;
            let url = request.url_mut();
            assert_eq!(url.origin().ascii_serialization(), ISSUER);
            url.set_scheme("http").unwrap();
            url.set_host(Some("127.0.0.1")).unwrap();
            url.set_port(Some(self.port.expect("missing OAuth fixture")))
                .unwrap();
            request
        };
        let response = self
            .http
            .execute(request)
            .await
            .map_err(|_| ErrorKind::ConnectionAborted)?;
        if !response.status().is_success() {
            return Err(ErrorKind::InvalidData.into());
        }
        let (parts, body) = axum::http::Response::<reqwest::Body>::from(response).into_parts();
        let bytes = to_bytes(Body::new(body), 64 * 1024)
            .await
            .map_err(|_| ErrorKind::InvalidData)?;
        Ok(HttpResponse::from_parts(parts, bytes.to_vec()))
    }

    async fn document(&self, request: RequestBuilder) -> Result<Value> {
        let response = self.send(request.build()).await?;
        serde_json::from_slice(response.body())
            .map_err(|_| anyhow!("Invalid Connector OAuth response"))
    }

    async fn metadata(&self, register: bool) -> Result<()> {
        let resource = self
            .document(
                self.http
                    .get(format!("{ISSUER}/.well-known/oauth-protected-resource/mcp")),
            )
            .await
            .context("Cannot verify Connector resource metadata")?;
        let issuer = self
            .document(
                self.http
                    .get(format!("{ISSUER}/.well-known/oauth-authorization-server")),
            )
            .await
            .context("Cannot verify Connector issuer metadata")?;
        verify_metadata(&resource, &issuer, register)
    }

    async fn register(&self, redirect: &str) -> Result<String> {
        let body = json!({
            "client_name": "intervals-icu-mcp (independent desktop client)",
            "application_type": "native", "token_endpoint_auth_method": "none",
            "redirect_uris": [redirect], "response_types": ["code"],
            "grant_types": ["authorization_code", "refresh_token"], "scope": SCOPE
        });
        let reply = self
            .document(self.http.post(REGISTER).json(&body))
            .await
            .context("Connector registration failed; check support or configure INTERVALS_CONNECTOR_CLIENT_ID")?;
        ensure!(
            reply["client_secret"].is_null()
                && reply
                    .get("token_endpoint_auth_method")
                    .is_none_or(|method| method == "none")
                && reply
                    .get("redirect_uris")
                    .is_none_or(|uris| uris == &body["redirect_uris"]),
            "Unexpected Connector public client registration"
        );
        let id = reply["client_id"]
            .as_str()
            .filter(|id| valid_client_id(id))
            .context("Missing public client ID")?;
        Ok(id.to_owned())
    }

    pub(super) async fn authorize(
        &self,
        client_id: Option<String>,
        display: impl FnOnce(Url),
    ) -> Result<Grant> {
        self.metadata(client_id.is_none()).await?;
        let listener = callback::bind().await?;
        let redirect = format!("http://{}/callback", listener.local_addr()?);
        let id = match client_id {
            Some(id) => id,
            None => self.register(&redirect).await?,
        };
        let client = BasicClient::new(ClientId::new(id.clone()))
            .set_auth_uri(AuthUrl::new(AUTHORIZE.into())?)
            .set_token_uri(TokenUrl::new(TOKEN.into())?)
            .set_redirect_uri(RedirectUrl::new(redirect)?);
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let (url, state) = client
            .authorize_url(CsrfToken::new_random)
            .set_pkce_challenge(challenge)
            .add_scope(Scope::new(SCOPE.into()))
            .add_extra_param("resource", RESOURCE)
            .url();
        display(url);
        let code = callback::receive(listener, &state, Duration::from_secs(300)).await?;
        let token = client
            .exchange_code(code)
            .set_pkce_verifier(verifier)
            .add_extra_param("resource", RESOURCE)
            .request_async(&|request: HttpRequest| self.send(request.try_into()))
            .await
            .map_err(|_| anyhow!("Connector code exchange failed; {LOGIN_REQUIRED}"))?;
        Grant::new(id, token)
    }

    pub(super) async fn refresh(&self, grant: &Grant) -> Result<Grant> {
        let previous = grant.token.refresh_token().context(LOGIN_REQUIRED)?;
        self.metadata(false).await?;
        let mut token = BasicClient::new(ClientId::new(grant.client_id.clone()))
            .set_token_uri(TokenUrl::new(TOKEN.into())?)
            .exchange_refresh_token(previous)
            .add_extra_param("resource", RESOURCE)
            .request_async(&|request: HttpRequest| self.send(request.try_into()))
            .await
            .map_err(|_| anyhow!("Connector refresh failed; {LOGIN_REQUIRED}"))?;
        // RFC 6749 §6: only an actual refresh may inherit the previous refresh token.
        if token.refresh_token().is_none() {
            token.set_refresh_token(Some(previous.clone()));
        }
        Grant::new(grant.client_id.clone(), token)
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, net::Ipv4Addr};

    use super::*;
    use crate::connector_login::decode_grant;
    use axum::{
        Form, Json, Router,
        http::HeaderMap,
        routing::{get, post},
    };
    use oauth2::PkceCodeVerifier;
    use tokio::{
        net::TcpListener,
        sync::{mpsc, oneshot},
    };

    fn published() -> (Value, Value) {
        (
            json!({"resource": RESOURCE, "authorization_servers":[ISSUER],
            "scopes_supported":[SCOPE], "bearer_methods_supported":["header"]}),
            json!({
                "issuer": ISSUER, "protected_resources":[RESOURCE],
                "authorization_endpoint":"https://mcp.intervals.icu/authorize",
                "token_endpoint":"https://mcp.intervals.icu/token",
                "registration_endpoint":"https://mcp.intervals.icu/register",
                "token_endpoint_auth_methods_supported":["none"],
                "code_challenge_methods_supported":["S256"],
                "authorization_response_iss_parameter_supported":true,
                "scopes_supported":[SCOPE], "response_types_supported":["code"],
                "response_modes_supported":["query"], "grant_types_supported":["authorization_code","refresh_token"]
            }),
        )
    }

    #[test]
    fn metadata_cannot_change_endpoints_issuer_resource_or_pkce() {
        let (resource, issuer) = published();
        verify_metadata(&resource, &issuer, true).unwrap();
        for field in [
            "resource",
            "authorization_servers",
            "scopes_supported",
            "bearer_methods_supported",
        ] {
            let mut other = resource.clone();
            other[field] = json!("https://other.invalid");
            assert!(verify_metadata(&other, &issuer, true).is_err());
        }
        for field in [
            "issuer",
            "protected_resources",
            "authorization_endpoint",
            "token_endpoint",
            "registration_endpoint",
            "code_challenge_methods_supported",
            "authorization_response_iss_parameter_supported",
            "token_endpoint_auth_methods_supported",
        ] {
            let mut other = issuer.clone();
            other[field] = json!("https://other.invalid");
            assert!(verify_metadata(&resource, &other, true).is_err());
        }
    }

    fn with_metadata() -> Router {
        let (resource, issuer) = published();
        Router::new()
            .route(
                "/.well-known/oauth-protected-resource/mcp",
                get(async || Json(resource)),
            )
            .route(
                "/.well-known/oauth-authorization-server",
                get(async || Json(issuer)),
            )
    }

    async fn fixture(app: Router) -> Provider {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let mut provider = Provider::new().unwrap();
        provider.port = Some(listener.local_addr().unwrap().port());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        provider
    }

    #[tokio::test]
    async fn public_registration_pkce_exchange_and_refresh_rotation_use_the_same_resource() {
        let (registered, mut registrations) = mpsc::unbounded_channel();
        let (sent, mut requests) = mpsc::unbounded_channel();
        let register = async move |Json(body): Json<Value>| {
            registered.send(body.clone()).unwrap();
            Json(json!({
                "client_id":"desktop", "token_endpoint_auth_method":"none",
                "redirect_uris":body["redirect_uris"]
            }))
        };
        let exchange =
            async move |headers: HeaderMap, Form(form): Form<HashMap<String, String>>| {
                assert!(!headers.contains_key("Authorization"));
                let mut reply = json!({
                    "access_token":"synthetic-only", "expires_in":3600, "token_type":"Bearer"
                });
                match form.get("refresh_token").map(String::as_str) {
                    None => reply["refresh_token"] = "first".into(),
                    Some("first") => reply["refresh_token"] = "rotated".into(),
                    Some("rotated") => (),
                    _ => panic!("unexpected refresh"),
                }
                sent.send(form).unwrap();
                Json(reply)
            };
        let app = with_metadata()
            .route("/register", post(register))
            .route("/token", post(exchange));
        let provider = fixture(app).await;
        let mut states = vec![];
        for id in [None, Some("desktop".to_owned())] {
            let (display, browser) = oneshot::channel();
            let login = provider.authorize(id, |url| display.send(url).unwrap());
            let visit = async {
                let url: Url = browser.await.unwrap();
                assert_eq!(url.origin().ascii_serialization(), ISSUER);
                assert_eq!(url.path(), "/authorize");
                let params: HashMap<_, _> = url.query_pairs().into_owned().collect();
                assert_eq!(params["client_id"], "desktop");
                assert_eq!(params["resource"], RESOURCE);
                assert_eq!(params["scope"], SCOPE);
                assert_eq!(params["response_type"], "code");
                assert_eq!(params["code_challenge_method"], "S256");
                assert!(!params.contains_key("code_verifier"));
                assert!(params["redirect_uri"].starts_with("http://127.0.0.1:"));
                if states.is_empty() {
                    let dcr = registrations.try_recv().unwrap();
                    assert_eq!(dcr["application_type"], "native");
                    assert_eq!(dcr["token_endpoint_auth_method"], "none");
                    assert_eq!(dcr["redirect_uris"], json!([params["redirect_uri"]]));
                } else {
                    assert!(registrations.try_recv().is_err());
                }
                states.push(params["state"].clone());
                let url = format!(
                    "{}?state={}&iss={ISSUER}&code=synthetic-code",
                    params["redirect_uri"], params["state"]
                );
                let response = provider.http.get(url).send().await.unwrap();
                assert!(response.status().is_success());
                params
            };
            let (grant, params) = tokio::join!(login, visit);
            let bytes = serde_json::to_vec(&grant.unwrap()).unwrap();
            let grant = decode_grant(&bytes, Some("desktop")).unwrap();
            let code = requests.try_recv().unwrap();
            assert_eq!(code["grant_type"], "authorization_code");
            assert_eq!(code["client_id"], "desktop");
            assert_eq!(code["resource"], RESOURCE);
            assert_eq!(code["redirect_uri"], params["redirect_uri"]);
            assert_eq!(code["code"], "synthetic-code");
            let verifier = PkceCodeVerifier::new(code["code_verifier"].clone());
            assert_eq!(
                PkceCodeChallenge::from_code_verifier_sha256(&verifier).as_str(),
                params["code_challenge"]
            );
            let rotated = provider.refresh(&grant).await.unwrap();
            let retained = provider.refresh(&rotated).await.unwrap();
            assert_eq!(retained.token.refresh_token().unwrap().secret(), "rotated");
            for previous in ["first", "rotated"] {
                let refresh = requests.try_recv().unwrap();
                assert_eq!(refresh["grant_type"], "refresh_token");
                assert_eq!(refresh["refresh_token"], previous);
                assert_eq!(refresh["client_id"], "desktop");
                assert_eq!(refresh["resource"], RESOURCE);
                assert!(!refresh.contains_key("client_secret"));
            }
        }
        assert_ne!(states[0], states[1]);
    }

    #[tokio::test]
    async fn missing_or_rejected_refresh_requests_a_new_login_without_disclosing_secrets() {
        let token = serde_json::from_value(json!({
            "access_token":"synthetic-only", "expires_in":1, "token_type":"Bearer"
        }))
        .unwrap();
        let mut grant = Grant::new("desktop".into(), token).unwrap();
        assert!(grant.expiring(grant.issued_at));
        // Missing refresh credentials require no network call.
        let error = Provider::new()
            .unwrap()
            .refresh(&grant)
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains("login"));
        grant
            .token
            .set_refresh_token(Some(oauth2::RefreshToken::new("synthetic-refresh".into())));
        let rejected = async || {
            let body = json!({"error":"invalid_grant", "error_description":"synthetic-refresh"});
            (axum::http::StatusCode::BAD_REQUEST, Json(body))
        };
        let app = with_metadata().route("/token", post(rejected));
        let error = fixture(app).await.refresh(&grant).await.err().unwrap();
        assert!(error.to_string().contains("login"));
        assert!(!format!("{error:?}").contains("synthetic-"));
    }

    #[tokio::test]
    async fn refuses_redirects_and_does_not_expose_provider_error_bodies() {
        let (resource, issuer) = published();
        let app = Router::new()
            .route(
                "/.well-known/oauth-protected-resource/mcp",
                get(async || axum::response::Redirect::temporary("/elsewhere")),
            )
            .route("/elsewhere", get(async || Json(resource)))
            .route(
                "/.well-known/oauth-authorization-server",
                get(async || Json(issuer)),
            );
        assert!(fixture(app).await.metadata(false).await.is_err());
        let app = with_metadata().route(
            "/register",
            post(async || Json(json!({"client_id":"desktop", "client_secret":"private"}))),
        );
        let result = fixture(app)
            .await
            .authorize(None, |_| panic!("not public"))
            .await;
        assert!(!format!("{:?}", result.err().unwrap()).contains("private"));
    }
}
