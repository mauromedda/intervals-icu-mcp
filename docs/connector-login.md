# Personal sign-in to the official Connector

This independent binary can act as a desktop OAuth client of the
[Intervals.icu Connector](https://www.intervals.icu/connector/). Use **one owner** per OS account.
You need an Intervals.icu **Supporter** subscription, a trusted local browser, a private interactive
terminal, and access to your desktop's unlocked credential store. No API key, app secret, hosted
callback or separate authorization server is needed. If your MCP client supports remote OAuth,
[connecting it directly](official-connector.md) is another option.

1. Stop other instances using the official backend. In the terminal, run
   `intervals-icu-mcp login` **yourself**, not through a model, tool or MCP configuration.
   Use the [installed binary's absolute path](../README.md#install-a-prebuilt-binary) if needed.
   `login` and `logout` are standalone commands; omit `--backend`, `--transport` and `--port`.
2. Open the private `https://mcp.intervals.icu/authorize` link printed on stderr in a browser
   **on the same computer**. Don't share the link, the callback URL or a terminal transcript.
   Review the account, permissions and data sharing before consenting. The only advertised scope
   is `intervals:read`; **that is not a guarantee of read-only access**. Some tools can make
   immediate changes. Require human approval for each change in your client.
3. Wait for success in the terminal. Configure your MCP client to launch the binary with
   arguments `--backend official` over **stdio** ([example](../README.md#official-connector-over-stdio)).
   Run it as the same OS user in the same desktop session. No login link or sign-in tool is sent
   to the model. Signing in does not change the default local REST backend, and the HTTP listener
   cannot serve the official adapter.

## Storage, expiry and sign-out

The public client ID and grant are stored together under `intervals-icu-mcp` / `official-connector`
in macOS Keychain, Windows Credential Manager or the Linux desktop Secret Service (e.g. GNOME
Keyring with an unlocked default collection and a session D-Bus). The `keyring` v4 `v1` backend
uses Rust zbus on Linux; no libdbus development package is needed. There's no file fallback.
Headless shells, containers and WSL may lack access. A grant larger than the OS credential size
limit cannot be saved.

On startup the official backend refreshes a grant nearing its reported expiry when possible.
There's no background refresh. If a running session expires, restart it; if the grant is denied,
lacks a usable refresh token or doesn't report an expiry and stops working, run `login` again.
Avoid concurrent sign-ins, sign-outs or simultaneous starts near expiry.

To disconnect, stop running instances, run `intervals-icu-mcp logout` to clear the local record,
and **revoke access in Intervals.icu Settings → connected apps**. Local logout does not revoke a
remote grant, clear another client's session, erase prior disclosures, or unset environment variables.

## Alternatives and troubleshooting

- By default login requests dynamic registration of a public native client, then reuses the saved
  client ID. For an existing dedicated **public** registration, set `INTERVALS_CONNECTOR_CLIENT_ID`
  for login. The registration must allow `http://127.0.0.1:<ephemeral-port>/callback` with variable
  loopback ports per RFC 8252. Never supply a secret. If a registration becomes stale, use logout
  and then login to register again.
- Only if you already manage a dedicated OAuth grant for `https://mcp.intervals.icu/mcp` externally,
  pass `INTERVALS_CONNECTOR_ACCESS_TOKEN` from a secret manager to the official process. This
  overrides the store, isn't saved or refreshed, and must be unset before interactive login. Never
  use a personal API key, REST access token or incoming MCP bearer. Opaque tokens can't be checked
  for audience here. Avoid putting tokens in config, shell history, chat or tool arguments. Other
  processes may inherit environment secrets.
- Login checks the fixed [resource metadata](https://mcp.intervals.icu/.well-known/oauth-protected-resource/mcp)
  and [issuer metadata](https://mcp.intervals.icu/.well-known/oauth-authorization-server) before
  using authorization code + PKCE S256. Only the matching state and issuer can finish the temporary
  IPv4 loopback callback. If it times out after five minutes, start a fresh login; don't paste a
  code anywhere. Check browser locality, firewall policy, desktop store and direct HTTPS access.
  OAuth requests don't use proxies or follow redirects. An issuer/metadata mismatch is a hard stop.
- Tests use synthetic grants and loopback fixtures, not a live account or OS credential store.
  Live registration, variable loopback acceptance, provider responses and platform keychain behavior
  remain unverified. If unsupported, use direct client sign-in rather than relaxing these checks.
