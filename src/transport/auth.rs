//! Mutually exclusive local bearer and single-owner OAuth resource-server modes.
use std::{
    collections::HashSet,
    ffi::OsString,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, ensure};
use axum::http::StatusCode;
use jsonwebtoken::{
    Algorithm, DecodingKey, Validation, decode, decode_header, get_current_timestamp,
    jwk::{JwkSet, KeyAlgorithm, KeyOperations, PublicKeyUse},
};
use reqwest::{Client, Url, redirect::Policy};
use serde::Deserialize;
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use tokio::sync::Mutex;

pub(super) const METADATA: &str = "/.well-known/oauth-protected-resource/mcp";
const READ_SCOPE: &str = "intervals:read";
pub(super) const WRITE_SCOPE: &str = "intervals:write";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Access {
    ReadOnly,
    ReadWrite,
}

pub(super) struct Auth {
    pub resource: Url,
    mode: Mode,
}

enum Mode {
    Token(String),
    OAuth(Box<OAuth>),
}

impl Auth {
    pub fn from_env(port: u16, read: impl Fn(&str) -> Option<OsString>) -> Result<Self> {
        let get = |name: &str| {
            read(name)
                .map(|s| s.into_string().map_err(|_| anyhow!("{name} must be UTF-8")))
                .transpose()
        };
        let issuer = get("INTERVALS_MCP_OAUTH_ISSUER")?;
        let jwks = get("INTERVALS_MCP_OAUTH_JWKS_URL")?;
        let resource = get("INTERVALS_MCP_OAUTH_RESOURCE")?;
        let owner = get("INTERVALS_MCP_OAUTH_OWNER_SUBJECT")?;
        if let Some(token) = get("INTERVALS_MCP_TOKEN")? {
            ensure!(
                issuer.is_none() && jwks.is_none() && resource.is_none() && owner.is_none(),
                "configure either INTERVALS_MCP_TOKEN or OAuth, not both"
            );
            let secret = token.trim_end_matches('=');
            ensure!(
                secret.len() >= 32
                    && secret
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"-._~+/".contains(&c))
                    && secret.bytes().collect::<HashSet<_>>().len() >= 8,
                "use a random INTERVALS_MCP_TOKEN of at least 32 bearer characters"
            );
            for name in ["INTERVALS_API_KEY", "INTERVALS_ACCESS_TOKEN"] {
                ensure!(
                    !get(name)?.is_some_and(|s| s.trim() == token),
                    "INTERVALS_MCP_TOKEN must not reuse upstream credentials"
                );
            }
            return Ok(Self {
                resource: Url::parse(&format!("http://127.0.0.1:{port}/mcp"))?,
                mode: Mode::Token(token),
            });
        }
        let (Some(issuer), Some(jwks), Some(resource), Some(owner)) =
            (issuer, jwks, resource, owner)
        else {
            anyhow::bail!(
                "HTTP requires INTERVALS_MCP_TOKEN or all four INTERVALS_MCP_OAUTH_* settings"
            );
        };
        https_url(&issuer).context("invalid OAuth issuer")?;
        let jwks = https_url(&jwks).context("invalid OAuth JWKS URL")?;
        let url = https_url(&resource).context("invalid OAuth resource URL")?;
        ensure!(url.path() == "/mcp", "the OAuth resource must end in /mcp");
        ensure!(
            !owner.is_empty() && owner.trim() == owner,
            "invalid OAuth owner subject"
        );
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        validation.set_issuer(&[&issuer]);
        validation.set_audience(&[&resource]);
        validation.sub = Some(owner);
        validation.leeway = 0;
        validation.reject_tokens_expiring_in_less_than = 1;
        validation.validate_nbf = true;
        let client = Client::builder()
            .https_only(true)
            .redirect(Policy::none())
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .context("cannot initialize JWKS client")?;
        Ok(Self {
            resource: url,
            mode: Mode::OAuth(Box::new(OAuth {
                issuer,
                validation,
                client,
                jwks,
                cache: Mutex::new(None),
            })),
        })
    }

    pub fn origin(&self) -> String {
        self.resource.origin().ascii_serialization()
    }

    pub fn metadata(&self) -> Option<Value> {
        let Mode::OAuth(oauth) = &self.mode else {
            return None;
        };
        Some(json!({
            "resource": self.resource.as_str(),
            "authorization_servers": [oauth.issuer],
            "scopes_supported": [READ_SCOPE, WRITE_SCOPE],
            "bearer_methods_supported": ["header"],
        }))
    }

    pub fn challenge(&self, status: StatusCode, supplied_token: bool) -> String {
        let Mode::OAuth(_) = &self.mode else {
            return "Bearer".into();
        };
        let error = if status == StatusCode::FORBIDDEN {
            ", error=\"insufficient_scope\""
        } else if supplied_token {
            ", error=\"invalid_token\""
        } else {
            ""
        };
        format!(
            "Bearer resource_metadata=\"{}{METADATA}\", scope=\"{READ_SCOPE}\"{error}",
            self.origin()
        )
    }

    pub async fn verify(&self, token: &str) -> Result<Access, StatusCode> {
        match &self.mode {
            Mode::Token(secret) => bool::from(secret.as_bytes().ct_eq(token.as_bytes()))
                .then_some(Access::ReadWrite)
                .ok_or(StatusCode::UNAUTHORIZED),
            Mode::OAuth(oauth) => {
                let claims = oauth.claims(token).await.ok_or(StatusCode::UNAUTHORIZED)?;
                let has_scope = |scope| claims.scope.split(' ').any(|s| s == scope);
                if !has_scope(READ_SCOPE) {
                    return Err(StatusCode::FORBIDDEN);
                }
                Ok(if has_scope(WRITE_SCOPE) {
                    Access::ReadWrite
                } else {
                    Access::ReadOnly
                })
            }
        }
    }
}

// Keep the issuer's exact spelling (including an optional root slash) for metadata and iss.
fn https_url(value: &str) -> Option<Url> {
    let url = Url::parse(value).ok()?;
    let host = url.domain()?;
    (url.scheme() == "https"
        && host.contains('.')
        && !host.ends_with(".localhost")
        && host.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
        && url.port() != Some(0)
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && (url.as_str() == value
            || url.as_str().strip_suffix('/') == Some(value) && url.path() == "/"))
        .then_some(url)
}

struct OAuth {
    issuer: String,
    validation: Validation,
    client: Client,
    jwks: Url,
    cache: Mutex<Option<(Instant, JwkSet)>>,
}

#[derive(Deserialize)]
struct Claims {
    // Require single-valued issuer and audience in addition to the SDK's membership checks.
    #[serde(rename = "iss")]
    _issuer: String,
    #[serde(rename = "aud")]
    _audience: String,
    iat: u64,
    client_id: String,
    scope: String,
}

impl OAuth {
    async fn claims(&self, token: &str) -> Option<Claims> {
        let header = decode_header(token).ok()?;
        if header.alg != Algorithm::RS256
            || !matches!(
                header.typ?.to_ascii_lowercase().as_str(),
                "at+jwt" | "application/at+jwt"
            )
        {
            return None;
        }
        let kid = header.kid.filter(|kid| !kid.is_empty())?;
        let key = self.key(&kid).await?;
        let claims = decode::<Claims>(token, &key, &self.validation).ok()?.claims;
        (claims.iat <= get_current_timestamp() && !claims.client_id.is_empty()).then_some(claims)
    }

    async fn key(&self, kid: &str) -> Option<DecodingKey> {
        // Coalesce refreshes, including failures. Untrusted kid values never trigger extra fetches.
        let mut cache = self.cache.lock().await;
        if cache
            .as_ref()
            .is_none_or(|(until, _)| *until <= Instant::now())
        {
            let (keys, seconds) = match self.fetch_keys().await {
                Some(keys) => (keys, 300),
                None => (JwkSet::default(), 15),
            };
            *cache = Some((Instant::now() + Duration::from_secs(seconds), keys));
        }
        let jwk = cache.as_ref()?.1.find(kid)?;
        let attrs = &jwk.common;
        if !matches!(attrs.key_algorithm, None | Some(KeyAlgorithm::RS256))
            || !matches!(attrs.public_key_use, None | Some(PublicKeyUse::Signature))
            || attrs
                .key_operations
                .as_ref()
                .is_some_and(|ops| !ops.contains(&KeyOperations::Verify))
        {
            return None;
        }
        DecodingKey::from_jwk(jwk).ok()
    }

    async fn fetch_keys(&self) -> Option<JwkSet> {
        let mut response = self.client.get(self.jwks.clone()).send().await.ok()?;
        if response.status() != StatusCode::OK {
            return None;
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if body.len() + chunk.len() > 256 * 1024 {
                return None;
            }
            body.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&body).ok()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use aws_lc_rs::{
        encoding::{AsDer, Pkcs8V1Der},
        rsa::{KeyPair, KeySize},
    };
    use jsonwebtoken::{EncodingKey, Header, encode, jwk::Jwk};

    const ISSUER: &str = "https://identity.example.org";
    const RESOURCE: &str = "https://mcp.example.org/mcp";

    fn signing_key() -> EncodingKey {
        let pair = KeyPair::generate(KeySize::Rsa2048).unwrap();
        let der: Pkcs8V1Der = pair.as_der().unwrap();
        let key = pkcs8::PrivateKeyInfo::try_from(der.as_ref()).unwrap();
        EncodingKey::from_rsa_der(key.private_key)
    }

    pub(in crate::transport) async fn serve_jwks(
        auth: &mut Auth,
    ) -> anyhow::Result<(EncodingKey, Header, tokio::task::JoinHandle<()>)> {
        let key = signing_key();
        let mut header = Header::new(Algorithm::RS256);
        header.kid = Some("test-key".into());
        header.typ = Some("at+jwt".into());
        let mut jwk = Jwk::from_encoding_key(&key, Algorithm::RS256)?;
        jwk.common.key_id.clone_from(&header.kid);
        let Mode::OAuth(oauth) = &mut auth.mode else {
            panic!("expected OAuth")
        };
        // Swap only the test's configured endpoint and client, never contact an external issuer.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        oauth.jwks = Url::parse(&format!("http://{}/keys", listener.local_addr()?))?;
        oauth.client = Client::builder().no_proxy().build()?;
        let keys = axum::Router::new().route(
            "/keys",
            axum::routing::get(move |headers: axum::http::HeaderMap| async move {
                assert!(!headers.contains_key("Authorization"));
                axum::Json(JwkSet { keys: vec![jwk] })
            }),
        );
        let jwks_server = tokio::spawn(async move { axum::serve(listener, keys).await.unwrap() });
        Ok((key, header, jwks_server))
    }

    #[tokio::test]
    async fn oauth_requires_a_signed_access_token_for_one_owner_and_resource() -> anyhow::Result<()>
    {
        let mut auth = Auth::from_env(8000, |name| {
            Some(
                match name {
                    "INTERVALS_MCP_OAUTH_ISSUER" => ISSUER,
                    "INTERVALS_MCP_OAUTH_JWKS_URL" => "https://identity.example.org/keys",
                    "INTERVALS_MCP_OAUTH_RESOURCE" => RESOURCE,
                    "INTERVALS_MCP_OAUTH_OWNER_SUBJECT" => "owner",
                    _ => return None,
                }
                .into(),
            )
        })?;
        let (key, mut header, jwks_server) = serve_jwks(&mut auth).await?;
        let now = get_current_timestamp();
        let claims = json!({
            "iss": ISSUER, "aud": RESOURCE, "sub": "owner", "exp": now+60,
            "iat": now, "client_id": "sample", "scope": "intervals:read intervals:write"
        });
        let token = encode(&header, &claims, &key)?;
        assert_eq!(auth.verify(&token).await, Ok(Access::ReadWrite));
        jwks_server.abort();
        assert_eq!(auth.verify(&token).await, Ok(Access::ReadWrite));
        assert_eq!(
            auth.metadata().unwrap()["scopes_supported"],
            json!(["intervals:read", "intervals:write"])
        );
        for (field, bad) in [
            ("iss", json!("https://other.example.org")),
            ("iss", json!([ISSUER])),
            ("aud", json!("https://other.example.org/mcp")),
            ("aud", json!([RESOURCE, "other"])),
            ("sub", json!("other-user")),
            ("exp", json!(now - 1)),
            ("exp", json!(null)),
            ("nbf", json!(now + 60)),
            ("iat", json!(now + 60)),
        ] {
            let mut changed = claims.clone();
            changed[field] = bad;
            let token = encode(&header, &changed, &key)?;
            assert_eq!(
                auth.verify(&token).await,
                Err(StatusCode::UNAUTHORIZED),
                "{field}"
            );
        }
        for (scope, expected) in [
            ("intervals:read", Ok(Access::ReadOnly)),
            ("intervals:read intervals:writer", Ok(Access::ReadOnly)),
            ("intervals:write", Err(StatusCode::FORBIDDEN)),
            (
                "intervals:reader intervals:write",
                Err(StatusCode::FORBIDDEN),
            ),
        ] {
            let mut changed = claims.clone();
            changed["scope"] = json!(scope);
            let token = encode(&header, &changed, &key)?;
            assert_eq!(auth.verify(&token).await, expected, "{scope}");
        }
        let forged = encode(&header, &claims, &signing_key())?;
        assert_eq!(auth.verify(&forged).await, Err(StatusCode::UNAUTHORIZED));
        header.typ = Some("JWT".into());
        let id_token = encode(&header, &claims, &key)?;
        assert_eq!(auth.verify(&id_token).await, Err(StatusCode::UNAUTHORIZED));
        Ok(())
    }
}
