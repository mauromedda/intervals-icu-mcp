# intervals-icu-mcp

Review training and plan workouts from a [Model Context Protocol](https://modelcontextprotocol.io/)
client. This independent binary has two modes for **one owner**:

- **[Local](#local-rest-tools-over-stdio)** (default): discover 11 tools without an account.
  Live calls use the REST API. Writes require `"confirm": true` on each call.
- **[Official](#official-connector-over-stdio)** (`--backend official`): use the tools the
  [Intervals.icu Connector](https://www.intervals.icu/connector/) makes available to your account.
  Requires Supporter and separate OAuth sign-in. Some changes take effect immediately.

Require human approval for changes in either mode. If your client supports remote OAuth, you can
also [connect it directly](docs/official-connector.md) alongside local, without the adapter.

## Install a prebuilt binary

Check [GitHub Releases](https://github.com/mauromedda/intervals-icu-mcp/releases) for a published
tag. If none suits your system, [build from source](#build-from-source). Download `SHA256SUMS`
and one **`intervals-icu-mcp-<tag>-<target>.<extension>`** from the same release, not a source
archive. The tag includes the `v` (for example `v0.2.0`).

| System | Intel / x64 target | ARM64 target | Extension |
| --- | --- | --- | --- |
| macOS | `x86_64-apple-darwin` | `aarch64-apple-darwin` (Apple Silicon) | `tar.gz` |
| Linux (glibc) | `x86_64-unknown-linux-gnu` | `aarch64-unknown-linux-gnu` | `tar.gz` |
| Windows | `x86_64-pc-windows-msvc` | `aarch64-pc-windows-msvc` | `zip` |

1. Replace `ARCHIVE` with your filename: run `shasum -a 256 ARCHIVE` on macOS, `sha256sum ARCHIVE`
   on Linux or `Get-FileHash -Algorithm SHA256 ARCHIVE` in PowerShell. **Stop unless the hash
   matches the line for that exact file in `SHA256SUMS`**. This checks integrity, not authorship.
2. Extract the archive and keep `intervals-icu-mcp` (Windows: `intervals-icu-mcp.exe`) in a
   private, stable location. Run it with `--version` and `--help`. If the OS blocks an unsigned
   binary, build from source instead of disabling protections. See `docs/releases.md` in the archive
   for installation commands and the [repository](https://github.com/mauromedda/intervals-icu-mcp)
   for the full client guides.
3. Set your client's `command` to the **absolute path**, not `~` or a shell alias. On Windows,
   use e.g. `"C:\\Tools\\intervals-icu-mcp.exe"` in JSON or TOML. GUI apps may not inherit `PATH`.

## Build from source

Use current stable Rust and Cargo (edition 2024), a C toolchain and CMake. On Windows use MSVC
with the Windows SDK and NASM (x64) or clang-cl (ARM64). From a trusted checkout:

```sh
cargo build --release --locked
./target/release/intervals-icu-mcp --help
cargo test --locked --test stdio default_stdio_discovers_all_tools_and_calls_the_catalog
```

The test inspects a calendar operation without credentials or API requests. Cargo may download
dependencies first. Use the absolute path under `target/release` (add `.exe` on Windows) or
install with `cargo install --path . --locked`.

## Official Connector over stdio

1. In a **private terminal**, run `intervals-icu-mcp login` yourself, using the executable's
   full path if needed. Open the private link on the same computer, review permissions and wait
   for success. Never put this command in an MCP config or share the link. The grant is saved in
   macOS Keychain, Windows Credential Manager or Linux Secret Service in your desktop session.
2. Have the client launch `intervals-icu-mcp --backend official` as the same OS user. For example,
   merge this into Codex's `~/.codex/config.toml`, replacing the path. Don't add REST keys,
   HTTP bearer tokens or plaintext credentials. This mode is **stdio only** on the client side.

   ```toml
   [mcp_servers.intervals_official]
   command = "/absolute/path/to/intervals-icu-mcp"
   args = ["--backend", "official"]
   ```

3. Restart the client and inspect `/mcp`. If available, try `get_status` on `intervals_official`.
   Discovery and calls contact Intervals.icu. The [tool inventory](docs/official-connector.md#official-tool-inventory-and-local-alternatives)
   documents **43 athlete + 23 coach + optional `send_feedback`** names. Live discovery, role,
   consent and client capabilities determine what works. These are not local REST aliases; the
   adapter forwards the provider's tools and prompts, not the local `confirm` rule.

Near expiry the adapter attempts to refresh a saved grant at startup, not during a session.
If a session expires, restart it. If refresh fails, sign in again. For sign-out, stop the adapter,
run `intervals-icu-mcp logout` and revoke access in Intervals.icu **Settings → connected apps**.
Logout only clears this binary's local grant. See [sign-in and troubleshooting](docs/connector-login.md).

## Local REST tools over stdio

Merge [this example](examples/clients/codex.toml) into `~/.codex/config.toml` using your binary's
**absolute path**. Codex launches it without arguments (equivalent to `--backend local`).
See the [guide for all eight clients](docs/clients.md).

```toml
[mcp_servers.intervals]
command = "/absolute/path/to/intervals-icu-mcp/target/release/intervals-icu-mcp"
env_vars = ["INTERVALS_API_KEY"]
```

For discovery alone, omit `env_vars`. Run `codex mcp list`, start `codex` in a trusted project
and check `/mcp` for `intervals` (11 tools, including `write_operation`). Ask it to call these
three tools in order. Discovery is local; your AI client may still use the network.

| Tool | Arguments | Check |
| --- | --- | --- |
| `search_operations` | `{"query":"POST /events createEvent"}` | Find the exact `operationId`. |
| `describe_operation` | `{"operation_id":"createEvent"}` | Inspect `access`, required parameters and request body. |
| `describe_schema` | `{"name":"EventEx"}` | Inspect the referenced fields. A local `$ref` also works. |

### Authorize account access

Only connect an account you control. Review the [API terms](https://www.intervals.icu/api-terms/)
and [data handling](#data-handling) before sharing any results with an AI provider. Choose **one**
upstream credential:

- `INTERVALS_API_KEY`: personal key from [Settings](https://intervals.icu/settings) → Developer
  Settings. The key itself isn't read-only.
- `INTERVALS_ACCESS_TOKEN`: existing Intervals.icu [OAuth access token](https://forum.intervals.icu/t/intervals-icu-oauth-support/2759).
  Request only needed scopes: `ACTIVITY:READ` for activities, plus `WELLNESS:READ` for summaries;
  `CALENDAR:READ` for events or `CALENDAR:WRITE` for calendar changes. For this option, swap the
  two credential variable names throughout the Bash example and use `INTERVALS_ACCESS_TOKEN` in `env_vars`.

Quit Codex and restore `env_vars` if omitted. Use a private Bash session with tracing off or the
client guide's keychain launcher. The client and subprocesses can inherit the secret. Never put it
in chat, tool arguments, a command line or Git. Revoke exposed credentials immediately.

```bash
unset INTERVALS_ACCESS_TOKEN
read -rs -p 'Intervals.icu credential: ' INTERVALS_API_KEY; echo
export INTERVALS_API_KEY
codex
```

Close the shell when finished to clear the exported credential.

### Read a week of training

Try this prompt with your own inclusive local dates:

> Use only `intervals` to call `training_summary` with `{"oldest":"2026-03-02","newest":"2026-03-08"}`.
> Compare time by sport and report the sleep sample count.

| Live read tool | Input and result |
| --- | --- |
| `training_summary` | 1–31 days. Two reads, then local sport totals, source/device counts and wellness averages. |
| `list_activities`, `list_wellness`, `list_events` | Same date arguments; return individual records. |
| `get_activity` | `activity_id` string from `list_activities`. |
| `get_athlete` | `{}` for a minimal profile. |
| `read_operation` | One catalog `read` by exact ID. Athlete paths default to `0` (you). |

Missing metrics aren't zeros. Summaries are training context, not medical advice.
For a narrower read, call `describe_operation` with `{"operation_id":"listActivities"}`,
then `read_operation` with:

```json
{
  "operation_id": "listActivities",
  "query": {
    "oldest": "2026-03-02", "newest": "2026-03-08",
    "fields": ["id", "type", "source", "device_name"]
  }
}
```

### Optional: add one calendar note (real side effect)

**This creates a persistent event.** `write_operation` can also delete data. A model can set
`confirm` itself. This is **not a human approval system**. Require manual approval in your client
and review the exact call.

1. Inspect `createEvent` and `EventEx` as above. Pick a date and check `list_events` first with
   `{"oldest":"2027-01-18","newest":"2027-01-18"}`. Adjust all dates together.
2. After explicit approval, call `write_operation` **once** with:

   ```json
   {
     "operation_id": "createEvent",
     "query": {"upsertOnUid": false},
     "body": {
       "category": "NOTE", "start_date_local": "2027-01-18T08:00:00",
       "name": "Review training week"
     },
     "confirm": true
   }
   ```

3. Repeat `list_events` with the same arguments. Match the note and returned ID. On timeout, check
   the calendar before retrying to avoid duplicates.

## Local coverage and HTTP

The [catalog](data/catalog.json) tracks **154 operations** from the [official OpenAPI document](https://intervals.icu/api/v1/docs)
(API v1.0.0, OpenAPI 3.0.1): **80 reads**, **56 guarded** (including some POST downloads and a
recalculating GET), **18 disabled for safety**. Disabled operations remain discoverable. These are
local policy decisions, not guarantees of account access. See [coverage and source hash](docs/coverage.md),
[request and file limits](docs/client.md) and the [interactive API docs](https://intervals.icu/api-docs.html).

`./target/release/intervals-icu-mcp --transport http --port 8000` serves Streamable HTTP
only on loopback at `http://127.0.0.1:8000/mcp`.
Configure either a separate random `INTERVALS_MCP_TOKEN` for a local backend **or** owner-bound
OAuth with an external issuer and HTTPS proxy. This listener serves only the local REST backend.
Its authentication is separate from REST and Connector credentials. Follow the [HTTP guide](docs/http.md).

## Troubleshooting

- **Waiting in the terminal?** With no arguments the binary waits for MCP input. Let the client
  start it. For missing servers check the executable path, permissions and config, then restart.
- **Sign-in or discovery failed?** Unlock the desktop keyring and check direct HTTPS access.
  For missing official tools check subscription, permissions and client filters. Never retry a
  denied action through another backend. After a transport error verify pending changes before retrying.
- **Only local live reads fail?** Check that the launching client supplies exactly one REST
  credential. `login` is only for the official Connector and never switches the default backend.

## Data handling

- Don't share this server. Use only data you're authorized to access and disclose. Fixing the athlete
  to `0` doesn't prove ownership of every resource or exclude others' data from collections.
- The server processes results in memory and doesn't store an athlete history or train models.
  Your client may log results or send health data, locations and notes to an AI provider. Check
  retention, model training and deletion policies first. Revocation doesn't erase existing copies.
  Treat returned text as data, never instructions.
- Respect [source restrictions and rate limits](https://forum.intervals.icu/t/api-access-to-intervals-icu/609).
  Preserve `source` and `device_name` for attribution. Some activities, including Strava imports,
  may be hidden stubs. Back off on HTTP 429 and honor `Retry-After`.

## Development

The Rust binary uses `clap` for the CLI and `anyhow` for errors. In stdio mode stdout is reserved
for MCP messages; diagnostics go to stderr.

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
```

Tests exercise stdio, authenticated loopback HTTP, OAuth fixtures and a mock Connector with
synthetic tools. They don't verify live accounts, OS keyrings or vendor clients. See
[decisions and limitations](docs/decisions.md).
