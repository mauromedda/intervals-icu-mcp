# Decisions and limits

- **One owner, local first.** The default is `--backend local --transport stdio`, even after
  sign-in. Only local can serve HTTP; it binds to loopback and requires its own
  [authentication](http.md). One upstream credential serves every caller; this is not tenant
  isolation. Reject official HTTP before resolving credentials, opening a listener or contacting
  the provider. Keep `login` and `logout` separate from all server flags.
- **Personal Connector adapter, not REST emulation.** `--backend official` relays MCP between
  stdio and the fixed Intervals.icu endpoint over HTTPS. Discovery, pagination, permissions,
  confirmations and tool schemas belong to the peers, not the [documented inventory](official-connector.md).
  New tools may appear without a binary update. Client support for interactive requests matters;
  require human review. Never fall back to local, auto-approve or replay an uncertain write.
- **Dedicated sign-in.** [OAuth login](connector-login.md) uses a temporary loopback browser
  callback and the desktop keyring, not a plaintext file or REST credential. The adapter can
  refresh a saved grant on startup only; restart an expired session. Logout is local, not remote
  revocation. Registration and keyring behavior still need live platform verification. Direct
  client OAuth is an alternative, not a source of credentials for this process.
- **Local training assistant, not a bulk mirror.** Prefer focused reads and a local summary capped at 31
  days. No background sync, persistent athlete store or arbitrary URL forwarding. The client
  bounds requests and responses and never automatically retries an uncertain write.
- **Reviewed REST contract.** Embed a [pinned local catalog](coverage.md) so discovery
  needs no credential and upstream additions don't silently become callable. Access is classified
  by operation, not verb. For chats, distinguish reads and guarded writes from blocked access
  changes, sends and edits. The `findBestEfforts` label states the duration-or-distance rule
  without marking either parameter individually required. Unknown DTO field rules, multipart
  uploads and advanced filters still depend on the upstream API; see the [client contract](client.md).
- **Authorize local writes per call.** Always list all 11 local tools so changing data doesn't require a
  server restart. `write_operation` requires `"confirm": true` and a catalog `write` operation;
  blocked operations stay blocked. For HTTP OAuth, check the verified request's `intervals:write`
  scope on that tool only, in addition to the baseline `intervals:read` scope. Use an
  [explicit grant](http.md#authorizing-writes) rather than automatic OAuth step-up so read-only
  clients need no write consent. The client or operator must enforce human review because a
  model can set `confirm` itself.
- **Offline validation.** Keep `rmcp` and `rmcp-macros` at 3.7.0 in the lockfile. Enable the
  HTTP client transport at runtime as well as the server. Run the [development checks](../README.md#development)
  locally. Tests use synthetic data, including mock tools for all 67 documented names, not live
  credentials, keyrings, vendor sessions or a public deployment.
- **Snapshot restoration.** This repository starts a new Git history for the restored Rust source.
  The lockfile was regenerated offline with `rmcp` and `rmcp-macros` at 3.7.0. The catalog and
  coverage were regenerated from the [hash-pinned public API document](coverage.md), without
  changing the reviewed operation list.
