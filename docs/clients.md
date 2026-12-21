# Connect an MCP client

For the official tools, choose **one** `intervals_official` connection: [direct OAuth](official-connector.md)
or the [personal stdio adapter](../README.md#official-connector-over-stdio). For the adapter, run
[login](connector-login.md) separately, use `args` of `["--backend", "official"]` and omit the
REST `env`/`env_vars` entries. You can keep `intervals` alongside it.

The instructions below are for **`intervals`**, the default local REST backend.

Use **stdio** for a client running on your computer. It starts the server; no listener or public
URL is needed. Browser clients connect from their **backend**, not your browser. The HTTP examples
use **Streamable HTTP** at `/mcp`, not legacy SSE.

Both transports list **11 tools**, including `write_operation`. Each write requires `"confirm": true`.
A model can set this value, so require manual approval in your client for changes and deletions.

| Client | Example | Requirements |
| --- | --- | --- |
| Claude Code | [stdio JSON](../examples/clients/claude-code.json) | Trusted project, local process allowed |
| Codex CLI | [stdio TOML](../examples/clients/codex.toml) | Local Codex host |
| Pi | [stdio JSON](../examples/clients/pi.json) | Native MCP enabled (see 1.10.0 below) |
| Codex Desktop / app | [same TOML](../examples/clients/codex.toml) | Local Codex session, GUI environment |
| Claude Desktop | [stdio JSON](../examples/clients/claude-desktop.json) | Local MCP allowed by desktop policy |
| Claude.ai Web | [Custom connector](#claudeai-web) | Public HTTPS + OAuth; plan/role limits |
| ChatGPT Web | [Custom MCP server](#chatgpt-web) | Public HTTPS + OAuth; account/workspace permission |
| Open WebUI | [Native MCP](#open-webui) | Admin, backend on same loopback, separate bearer token |

The offline tests check the JSON/TOML examples, not live vendor clients or authenticated
Intervals.icu calls. Web examples give **form values**, not import files.
You still need a working client account or model provider and permission to use MCP. Check the
linked vendor instructions if menus or eligibility change.

## Local setup

1. [Install a binary](../README.md#install-a-prebuilt-binary) or [build from source](../README.md#build-from-source).
   Replace `/absolute/path/to/intervals-icu-mcp/target/release/intervals-icu-mcp` with its absolute
   path. Merge `intervals` into your existing config without overwriting other servers.
   Use **no arguments** for local stdio.
2. For discovery alone, omit `env` or `env_vars`. For live calls, give the server **exactly one**
   Intervals.icu credential. Examples use `INTERVALS_API_KEY`.
   To use `INTERVALS_ACCESS_TOKEN`, swap the two names in the Bash example and replace the key
   name in the config, including `${...}` references. Never commit a value, put it in a command
   argument or paste it into chat. Only use clients and projects you trust with this credential.
3. For CLI clients, inject the variable into the launching environment with a secret manager, or
   use this one-session Bash example before starting the client:

   ```bash
   unset INTERVALS_ACCESS_TOKEN
   read -rs -p 'Intervals.icu API key: ' INTERVALS_API_KEY; echo
   export INTERVALS_API_KEY
   ```

**Desktop paths and secrets:** GUI apps may not inherit your shell's `PATH` or exports. Use the
full path, not `~` or a shell alias. On Windows the binary ends in `intervals-icu-mcp.exe`; for
example, `"C:\\work\\intervals-icu-mcp\\target\\release\\intervals-icu-mcp.exe"` in JSON or TOML.
For GUI secret injection, you can instead set `command` to an absolute, private launcher that reads
one credential from your OS keychain, exports it and executes the absolute server binary. Remove
`env` or `env_vars` in that case. The launcher must write nothing to stdout except MCP messages.

### Claude Code

Merge [claude-code.json](../examples/clients/claude-code.json) into `.mcp.json` at the root of the
project **using** the server. Keep the `${INTERVALS_API_KEY}` reference literal. Start a new
Claude Code session there, review and approve the project server, then check `/mcp` or
`claude mcp list` for `intervals` → connected. [Claude Code MCP and scopes](https://code.claude.com/docs/en/mcp)

### Codex CLI and Codex Desktop / app

Use [codex.toml](../examples/clients/codex.toml) **once** in `~/.codex/config.toml` on the same
Codex host. A trusted project's `.codex/config.toml` can override it. `env_vars` forwards the
listed variables from the local Codex environment; the file contains names, not values.

- **CLI:** run `codex mcp list` to check registration. Start a new local session and use `/mcp`.
- **App:** select Codex in the [ChatGPT desktop app](https://learn.chatgpt.com/docs/app). Ensure the app
  process gets the variable (fully quit and launch its executable from that environment, or use
  the private launcher above). In **Settings → MCP servers**, check `intervals` is enabled, select
  **Restart** or reopen the app, then check `/mcp` in a new local thread. A hosted chat doesn't
  automatically get local servers.

[OpenAI MCP configuration for Codex CLI and desktop](https://developers.openai.com/codex/mcp/)

### Pi

Merge [pi.json](../examples/clients/pi.json) into `~/.pi/agent/mcp.json`. Trusted projects can
supply `.pi/mcp.json` overrides. Run `pi mcp list` (connects to **all** enabled servers), then
`/reload` and `/mcp` in Pi. Restart Pi if you changed its environment. With default `codemode`,
tools need not appear as direct model tools. An extension that takes over `/mcp` replaces native
session support even when the CLI check works. [Pi 1.10.0 native MCP](https://github.com/earendil-works/pi/blob/v1.10.0/packages/coding-agent/docs/mcp.md)

### Claude Desktop

Merge [claude-desktop.json](../examples/clients/claude-desktop.json) into the local config:

- macOS: `~/Library/Application Support/Claude/claude_desktop_config.json`
- Windows: `%APPDATA%\Claude\claude_desktop_config.json`
- Linux: `~/.config/Claude/claude_desktop_config.json`

Prefer the private launcher above. Otherwise restrict this file to your user and replace
`REPLACE_IN_PRIVATE_CONFIG_ONLY` **only there**: this stores plaintext. Don't assume `${...}`
expansion. Fully quit and reopen Claude. Check **+ → Connectors** or **Settings → Desktop app →
Extensions → Manage → Local MCP servers** (older layout: **Settings → Developer → Edit Config**).
This setup does not propagate to Claude.ai. [Manual config](https://modelcontextprotocol.io/docs/develop/connect-local-servers)
· [Desktop status and logs](https://support.claude.com/en/articles/10949351-getting-started-with-local-mcp-servers-on-claude-desktop)

## Hosted web clients

For **both** examples, first follow [HTTP deployment and OAuth](http.md): use an owner-only
OAuth protected resource behind a publicly reachable HTTPS reverse proxy with an external identity
provider (IdP). Example form values: **Name** `intervals`, **Server URL**
`https://intervals.example.com/mcp` (replace the hostname, HTTPS port 443), **Authentication**
`OAuth`. Neither web client can launch this checkout or reach your loopback. Keep the Intervals.icu
credential on the server. Don't use the local bearer token here, grant shared access or publish
this single-account connection. If you can't meet these requirements, use a local client instead.

For discovery and reads, request only `intervals:read`. If you need writes, [authorize both
scopes](http.md#authorizing-writes) up front or reconnect with a new grant. A denied write
won't trigger an automatic OAuth prompt.

### Claude.ai Web

[Custom connectors](https://support.claude.com/en/articles/11175166-get-started-with-custom-connectors-using-remote-mcp)
are available on Free (one), Pro, Max, Ultra, Team and Enterprise. For individual accounts open
[Connectors](https://claude.ai/customize/connectors) → **+ Add → Add custom connector**. For Team
or Enterprise an owner (or authorized Enterprise role) first uses **Organization settings →
Connectors → Add → Custom → Web**. Enter the URL, continue and check the name and OAuth method.
Choose registration supported by the IdP; for your own client register
`https://claude.ai/api/mcp/auth_callback` as its [redirect URI](https://claude.com/docs/connectors/building/authentication).
Select **Add**, then **Connect** as the owner. Enable it via **+ → Connectors** in a new chat.
Remove and re-add to change the URL.

### ChatGPT Web

[OpenAI documents full workspace support](https://help.openai.com/en/articles/12584461-connecting-custom-mcp-servers-in-chatgpt)
for Business (admins/owners) and Enterprise/Edu (also members with delegated creation permission).
Creation is web-only. Don't assume a personal plan or plugin directory access includes this feature.

Open [Plugins](https://chatgpt.com/plugins) → **+ → Add custom MCP server**. Use the form values
above, complete OAuth as prompted, review the risk notice, then **Create as a plugin**. If the IdP
requires registration, allow the [exact redirect URI shown by ChatGPT](https://developers.openai.com/plugins/build/auth#redirect-url).
Review discovered tools and install privately. In a new conversation select `@intervals` for the
message. Use **Refresh** on the plugin and start a new chat after tool changes.

The [current flow](https://developers.openai.com/plugins/deploy/connect-chatgpt) doesn't require
**Developer Mode**. If the legacy UI requests it, review the warning in Apps settings first. Use
**Settings → Apps → Create**, enter the same values and select **Scan Tools**. Complete OAuth, then
**Create** and keep the draft private. If creation is unavailable, check account and admin policy
rather than changing the server's authentication.

## Open WebUI

For a private instance with the **backend in the same network namespace** as the server, follow
[HTTP setup](http.md). In addition to one upstream credential, set a separate random
`INTERVALS_MCP_TOKEN` (at least 32 characters) on the server. Run the [built binary](#local-setup)
with your path:

```bash
"/absolute/path/to/intervals-icu-mcp/target/release/intervals-icu-mcp" --transport http --port 8000
```

As admin open **Settings → Integrations → Tools → Connectors → + → MCP**. Example fields:

| Field | Value |
| --- | --- |
| Type | MCP (Streamable HTTP) |
| Connection ID | `intervals` |
| URL | `http://127.0.0.1:8000/mcp` |
| Auth / Key | Bearer / actual `INTERVALS_MCP_TOKEN` value, without `Bearer ` prefix |
| Access | Owner only; the same key is used for everyone granted access |

Open WebUI sends `Authorization: Bearer <token>`. Choose **Verify Connection → Save**, then in a
new chat with a tool-capable model switch on **+ → Tools → intervals**. Verify again after changes.
In Docker, loopback means the container. A host alias alone doesn't expose a loopback-only
listener. Don't open the port publicly to fix this. [Open WebUI native MCP](https://docs.openwebui.com/features/tools/mcp/)

## Verify and troubleshoot

- Ask: **Use only intervals to call `search_operations(query="wellness")`.** Inspect the tool call
  and returned operations. This tests discovery and execution without contacting Intervals.icu;
  it doesn't test the upstream credential. The client itself may still use the network.
- Optional live read: `list_activities(oldest="YYYY-MM-DD", newest="YYYY-MM-DD")` with real dates
  for a short interval. Results may send private data to the client/model.
- Missing server? Check config scope, trust/approval, executable path, permissions and environment.
  Restart the client after rebuilding the binary or changing credentials.
- HTTP 401/403? Check which hop failed: local bearer key or hosted OAuth account/consent first;
  if only live reads fail, check the upstream credential. Never disable authentication. Redact
  credentials, headers, callback URLs and personal data before sharing diagnostics.
