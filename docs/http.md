# HTTP connections

`intervals-icu-mcp` defaults to **stdio**. Use that for a local process launched by
Claude Code, Codex CLI, Pi (native MCP), Codex Desktop or Claude Desktop.
HTTP is opt-in: `--transport http [--port 8000]` serves stateless MCP Streamable
HTTP at `http://127.0.0.1:8000/mcp`, not the legacy `/sse` transport. There is no
public bind option and no anonymous MCP endpoint.

This is a **single-owner** server. Configure its Intervals.icu credentials separately
(`INTERVALS_API_KEY` or `INTERVALS_ACCESS_TOKEN`). Never give those credentials to
an MCP client or to your external OAuth provider. The MCP bearer header is removed
before dispatch. Both modes list all 11 tools. Each `write_operation` call requires
`"confirm": true`; require human approval in the client before sending it.
Choose **one** of the following modes. Missing, incomplete or mixed HTTP auth
configuration stops startup; unset unused variables rather than setting them empty.

## Local server-to-server access (e.g. Open WebUI)

Use a trusted backend in the **same network namespace**, not JavaScript in a browser.
Only `INTERVALS_MCP_TOKEN` selects this mode. Unset the four OAuth variables below.
Generate a dedicated secret in a private shell with tracing disabled:

```sh
export INTERVALS_MCP_TOKEN="$(openssl rand -hex 32)"
intervals-icu-mcp --transport http --port 8000
```

Store that same value in the backend's secret store. Add an **MCP / Streamable
HTTP** server, URL `http://127.0.0.1:8000/mcp`, authentication **Bearer**. If the
field requests a token, supply the value only; if it requests a header, use
`Authorization: Bearer <value>`. Never use a query parameter or command-line
secret. The token must have at least 32 unpadded RFC 6750 bearer characters,
at least eight distinct characters, and differ from both upstream credentials.
These checks cannot establish randomness; use the generator. Rotate by replacing
the secret on both sides and restarting. Possession grants **all tools**,
including writes. Do not publish this mode or share the backend with other users.
`localhost` inside a separate container does not reach the host loopback.

## Hosted ChatGPT and Claude.ai connectors

A hosted service cannot reach your loopback. Use a public HTTPS reverse proxy
and a separate OAuth authorization server. This process is only the protected
resource: it does not issue tokens, handle callbacks or provide registration.

```sh
unset INTERVALS_MCP_TOKEN
export INTERVALS_MCP_OAUTH_ISSUER=https://identity.example.org
export INTERVALS_MCP_OAUTH_JWKS_URL=https://identity.example.org/keys
export INTERVALS_MCP_OAUTH_RESOURCE=https://mcp.example.org/mcp
export INTERVALS_MCP_OAUTH_OWNER_SUBJECT='stable-subject-of-the-owner'
intervals-icu-mcp --transport http --port 8000
```

Replace the examples with trusted configuration, not values taken from a token.
Use canonical HTTPS URLs with DNS names, no userinfo, query or fragment. Preserve
the issuer's exact spelling, including any trailing slash. The resource path
must be `/mcp`, with no trailing slash.

1. Configure the provider's [authorization server metadata](https://www.rfc-editor.org/rfc/rfc8414)
   (or compatible OIDC discovery) with matching issuer, authorization, token and
   JWKS endpoints. Support authorization code with PKCE S256, the RFC 8707
   `resource` parameter and the requested scopes. Enable refresh only according
   to your provider and client's policy.
2. Restrict resource grants to the owner's account and trusted clients. Support
   the connector's registration method: dynamic client registration (DCR),
   client ID metadata documents (CIMD), or manual registration if supported by
   that client. Use the **exact HTTPS redirect URI(s)** shown by the connector
   or its current vendor documentation; never wildcard them. Registration alone
   must grant no data access. Require user login/consent, and prevent service
   accounts or client credentials from receiving the owner's `sub`.
3. Issue short-lived **RS256 JWT access tokens** with `typ: at+jwt` (or
   `application/at+jwt`), a `kid` in the configured signing JWKS, string `iss`,
   single string `aud` equal to the full resource URL, stable `sub` equal to
   `INTERVALS_MCP_OAUTH_OWNER_SUBJECT`, nonempty `client_id`, numeric `iat` and
   `exp`, and space-delimited `scope` containing `intervals:read`. This scope
   suffices for discovery and reads. To call `write_operation`, the token must
   also contain `intervals:write`. `nbf` is honored; synchronize clocks.
   Use the subject for this issuer/client, not an email or an Intervals athlete ID.
   Pairwise subjects must match across clients.
4. Configure a TLS proxy on the same host/network namespace with a trusted
   certificate for the public resource name. Reject unknown hosts. Forward
   exactly `/mcp` and `/.well-known/oauth-protected-resource/mcp` unchanged to
   `http://127.0.0.1:8000` over HTTP/1.1. Preserve the public `Host` (including
   non-default port), `Origin` if present, single `Authorization`, MCP headers,
   `Accept`, response status and `WWW-Authenticate`. Never inject credentials.
   Don't redirect 401s to a login page. Disable buffering, caching and logging
   of secrets, query strings and bodies. Set timeouts, rate limits and an 8 MiB
   body limit. Do not expose the loopback port. A present `Origin` must exactly
   match the resource origin; cross-origin browser clients are not supported.
5. In ChatGPT's custom app/MCP settings or Claude.ai's custom connectors, add
   `https://mcp.example.org/mcp`, choose OAuth, and authorize as the owner.
   Availability depends on plan, workspace policy, OAuth provider and client
   capabilities; this is not a hosted service or a promise of vendor approval.

Discovery is public only at the advertised RFC 9728 path. Opaque tokens, ID
tokens and other token profiles are unsupported. The fixed JWKS endpoint must
be directly reachable over HTTPS without redirects (5 s timeout, 256 KiB cap).
Keys are cached for five minutes, including across `kid` misses; prepublish new
keys before switching. Failed refreshes deny access and are retried on demand
after 15 seconds. There is no online token revocation check.

### Authorizing writes

The initial `WWW-Authenticate` challenge requests only `intervals:read`. Keep that
scope alone for read-only clients. They still see `write_operation`, but calling it
returns an MCP tool error, not an OAuth challenge for automatic scope step-up.

- **Before connecting:** If writes are needed, allow both scopes for that client
  and owner at the provider. Set the client's OAuth `scope` parameter to
  `intervals:read intervals:write` for the MCP resource. Connect and consent as the owner.
- **After a denied write:** If the token only has `intervals:read`, disconnect the
  connector or revoke its grant at the provider. Reconnect and authorize both scopes
  as above. Refreshing a read-only grant cannot add write access.

If the client cannot request both scopes, keep it read-only or use one that can.

## Verify

`cargo test transport::` exercises real loopback SDK initialization, tool listing
and calls, authorization, discovery, body bounds and ephemeral signing keys
without live credentials or Intervals.icu traffic.

For a running server, use the same local token in a second private shell, or an
OAuth **access token** obtained through your configured provider. These commands
only initialize MCP; they don't call an Intervals tool. Keep shell tracing off.

```sh
url=http://127.0.0.1:8000/mcp  # OAuth: use the public resource URL instead
curl -si "$url"              # 401; OAuth challenge includes resource_metadata
# OAuth only: expect 200, exact resource, authorization_servers and scopes_supported
# curl -sS https://mcp.example.org/.well-known/oauth-protected-resource/mcp

# OAuth: substitute the provider's access-token variable for INTERVALS_MCP_TOKEN.
printf 'Authorization: Bearer %s\n' "$INTERVALS_MCP_TOKEN" | curl -si -H @- \
  -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
  --data '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"probe","version":"1"}}}' "$url"
```

Expect 200 and `result.serverInfo`, without a session ID. Invalid or expired
credentials or another user must receive 401. A valid OAuth token whose `scope`
lacks `intervals:read` gives 403. Calling `write_operation` with only
`intervals:read` returns an MCP tool error
naming `intervals:write`, without contacting Intervals.icu.
Wrong Host gives 421, wrong Origin 403, query strings 400, and oversized MCP
POSTs 413. If authorization or discovery fails, fix the provider or proxy, not
the listener address or the owner check.
