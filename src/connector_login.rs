//! Personal desktop credentials for the official Connector, not the REST or inbound MCP grant.
mod callback;
mod oauth;

use std::{
    env,
    ffi::OsString,
    io::{self, IsTerminal},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, anyhow, ensure};
use keyring::Entry;
use oauth2::{
    TokenResponse,
    basic::{BasicTokenResponse, BasicTokenType},
};
use serde::{Deserialize, Serialize};
use tokio::task::spawn_blocking;

use oauth::Provider;

const ISSUER: &str = "https://mcp.intervals.icu";
const RESOURCE: &str = "https://mcp.intervals.icu/mcp";
const SCOPE: &str = "intervals:read";
const TOKEN_ENV: &str = "INTERVALS_CONNECTOR_ACCESS_TOKEN";
const CLIENT_ENV: &str = "INTERVALS_CONNECTOR_CLIENT_ID";
const LOGIN_REQUIRED: &str = "run intervals-icu-mcp login in a private terminal";
const STORE_ERROR: &str =
    "Cannot access the Connector credential; check your unlocked OS credential store";

fn valid_bearer(value: &str) -> bool {
    let token = value.trim_end_matches('=');
    !token.is_empty()
        && token
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-._~+/".contains(&c))
}

fn valid_client_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 1024 && value.bytes().all(|c| c.is_ascii_graphic())
}

fn environment(name: &str, read: impl Fn(&str) -> Option<OsString>) -> Result<Option<String>> {
    let Some(value) = read(name) else {
        return Ok(None);
    };
    let value = value.into_string().map_err(|_| anyhow!("Invalid {name}"))?;
    let valid = if name == TOKEN_ENV {
        valid_bearer(&value)
    } else {
        valid_client_id(&value)
    };
    ensure!(valid, "Invalid {name}");
    for key in [
        "INTERVALS_API_KEY",
        "INTERVALS_ACCESS_TOKEN",
        "INTERVALS_MCP_TOKEN",
    ] {
        ensure!(
            !read(key).is_some_and(|v| v.to_string_lossy().trim() == value),
            "Use a dedicated {name}, not REST or incoming MCP credentials"
        );
    }
    Ok(Some(value))
}

fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

#[derive(Deserialize, Serialize)]
struct Grant {
    issuer: String,
    resource: String,
    client_id: String,
    issued_at: u64,
    token: BasicTokenResponse,
}

impl Grant {
    fn new(client_id: String, token: BasicTokenResponse) -> Result<Self> {
        let grant = Self {
            issuer: ISSUER.into(),
            resource: RESOURCE.into(),
            client_id,
            issued_at: now()?,
            token,
        };
        grant.validate()?;
        Ok(grant)
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.issuer == ISSUER
                && self.resource == RESOURCE
                && valid_client_id(&self.client_id)
                && self.token.token_type() == &BasicTokenType::Bearer
                && valid_bearer(self.token.access_token().secret())
                && self.token.expires_in() != Some(Duration::ZERO)
                && self
                    .token
                    .scopes()
                    .is_none_or(|scopes| scopes.len() == 1 && scopes[0].as_str() == SCOPE)
                && self
                    .token
                    .refresh_token()
                    .is_none_or(|token| !token.secret().is_empty()),
            "Invalid official Connector grant; {LOGIN_REQUIRED}"
        );
        Ok(())
    }

    fn expiring(&self, now: u64) -> bool {
        self.token.expires_in().is_some_and(|ttl| {
            self.issued_at.saturating_add(ttl.as_secs()) <= now.saturating_add(60)
        })
    }
}

fn decode_grant(bytes: &[u8], client_id: Option<&str>) -> Result<Grant> {
    let grant: Grant = serde_json::from_slice(bytes).map_err(|_| {
        anyhow!("Invalid Connector credential; run intervals-icu-mcp logout, then login")
    })?;
    grant
        .validate()
        .context("Invalid saved grant; run intervals-icu-mcp logout first")?;
    ensure!(
        client_id.is_none_or(|id| id == grant.client_id),
        "Connector client ID changed; {LOGIN_REQUIRED}"
    );
    Ok(grant)
}

fn entry() -> Result<Entry> {
    ensure!(!cfg!(test), "Tests must not access the OS credential store");
    Entry::new("intervals-icu-mcp", "official-connector").map_err(|_| anyhow!(STORE_ERROR))
}

fn read_secret() -> Result<Option<Vec<u8>>> {
    match entry()?.get_secret() {
        Ok(bytes) => Ok(Some(bytes)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => Err(anyhow!(STORE_ERROR)),
    }
}

async fn load() -> Result<Option<Vec<u8>>> {
    spawn_blocking(read_secret)
        .await
        .map_err(|_| anyhow!(STORE_ERROR))?
}

async fn save(before: Option<Vec<u8>>, grant: &Grant) -> Result<()> {
    let bytes = serde_json::to_vec(grant).map_err(|_| anyhow!(STORE_ERROR))?;
    spawn_blocking(move || {
        // Don't knowingly undo a concurrent logout or overwrite a newer login/rotation.
        ensure!(
            read_secret()? == before,
            "Connector credentials changed during sign-in or refresh; restart the client"
        );
        entry()?
            .set_secret(&bytes)
            .map_err(|_| anyhow!("Cannot save the Connector grant in your OS credential store"))
    })
    .await
    .map_err(|_| anyhow!(STORE_ERROR))?
}

/// Interactive CLI only; never called as part of stdio startup or tool dispatch.
pub async fn login() -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stderr().is_terminal(),
        "Connector login requires an interactive terminal"
    );
    ensure!(
        env::var_os(TOKEN_ENV).is_none(),
        "Unset {TOKEN_ENV} before login"
    );
    let configured = environment(CLIENT_ENV, |name| env::var_os(name))?;
    let before = load().await?;
    let id = match (configured, before.as_deref()) {
        (None, Some(bytes)) => Some(decode_grant(bytes, None)?.client_id),
        (id, _) => id,
    };
    let grant = Provider::new()?
        .authorize(id, |url| {
            eprintln!(
                "Open this private link in a browser on this computer within five minutes.\n\
                 Review the account and permissions; access may include changes. Do not share the link.\n\
                 {url}"
            );
        })
        .await?;
    save(before, &grant).await?;
    eprintln!("Signed in to the official Intervals.icu Connector.");
    Ok(())
}

/// Resolve an externally managed grant or refresh the desktop grant once at startup.
pub async fn access_token() -> Result<String> {
    if let Some(token) = environment(TOKEN_ENV, |name| env::var_os(name))? {
        return Ok(token);
    }
    let id = environment(CLIENT_ENV, |name| env::var_os(name))?;
    let before = load().await?;
    let mut grant = decode_grant(before.as_deref().context(LOGIN_REQUIRED)?, id.as_deref())?;
    if grant.expiring(now()?) {
        grant = Provider::new()?.refresh(&grant).await?;
        save(before, &grant).await?;
    }
    Ok(grant.token.access_token().secret().to_owned())
}

/// Clear only this OS user's local credential, not a remote grant or process environment.
pub fn logout() -> Result<()> {
    match entry()?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => (),
        Err(_) => return Err(anyhow!(STORE_ERROR)),
    }
    eprintln!(
        "Local Connector credential cleared. Revoke access in Intervals.icu Settings → connected apps and unset {TOKEN_ENV} if set."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_dedicated_connector_bearer_can_override_the_store() {
        let token = "fake-token_A+/==";
        let read = |key| environment(TOKEN_ENV, |name| (name == key).then(|| token.into()));
        assert_eq!(read(TOKEN_ENV).unwrap().as_deref(), Some(token));
        for key in [
            "INTERVALS_API_KEY",
            "INTERVALS_ACCESS_TOKEN",
            "INTERVALS_MCP_TOKEN",
        ] {
            assert!(read(key).unwrap().is_none());
            for variable in [TOKEN_ENV, CLIENT_ENV] {
                let error = environment(variable, |name| {
                    [variable, key].contains(&name).then(|| token.into())
                })
                .unwrap_err();
                assert!(!format!("{error:?}").contains(token));
            }
        }
        for bad in [
            "",
            "=",
            "Bearer private",
            "private\n",
            "bad=token",
            "private:token",
        ] {
            let error =
                environment(TOKEN_ENV, |name| (name == TOKEN_ENV).then(|| bad.into())).unwrap_err();
            assert!(!format!("{error:?}").contains("private"));
        }
    }

    #[test]
    fn cached_grants_are_bound_to_this_issuer_resource_and_public_client() {
        let original = serde_json::json!({
            "issuer": ISSUER, "resource": RESOURCE, "client_id": "desktop", "issued_at": 10,
            "token": {"access_token": "synthetic-secret", "token_type": "Bearer", "expires_in": 3600}
        });
        let decode = |grant: &serde_json::Value, id: &str| {
            decode_grant(&serde_json::to_vec(grant).unwrap(), Some(id))
        };
        let grant = decode(&original, "desktop").unwrap();
        assert!(!grant.expiring(11));
        assert!(grant.expiring(3609) && grant.expiring(3610));
        assert!(decode(&original, "other").is_err());
        for field in ["resource", "issuer"] {
            let mut other = original.clone();
            other[field] = "https://other.invalid".into();
            assert!(decode(&other, "desktop").is_err());
        }
        for (field, bad) in [
            ("access_token", "synthetic-secret\n"),
            ("token_type", "mac"),
            ("scope", "other"),
        ] {
            let mut other = original.clone();
            other["token"][field] = bad.into();
            let error = decode(&other, "desktop").err().unwrap();
            assert!(!format!("{error:?}").contains("synthetic-secret"));
        }
    }
}
