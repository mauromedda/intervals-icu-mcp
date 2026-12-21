# Decisions and limits

- **One owner, local first.** Stdio needs no listener. Optional HTTP binds only to loopback and
  requires its own [authentication](http.md). It neither provisions an identity provider nor
  hosts a service. One upstream credential serves every caller; this is not tenant isolation.
- **Training assistant, not a bulk mirror.** Prefer focused reads and a local summary capped at 31
  days. No background sync, persistent athlete store or arbitrary URL forwarding. The client
  bounds requests and responses and never automatically retries an uncertain write.
- **Reviewed contract, not live discovery.** Embed a [pinned catalog](coverage.md) so discovery
  needs no credential and upstream additions don't silently become callable. Access is classified
  by operation, not verb. For chats, distinguish reads and guarded writes from blocked access
  changes, sends and edits. The `findBestEfforts` label states the duration-or-distance rule
  without marking either parameter individually required. Unknown DTO field rules, multipart
  uploads and advanced filters still depend on the upstream API; see the [client contract](client.md).
- **Authorize writes per call.** Always list all 11 tools so changing data doesn't require a
  server restart. `write_operation` requires `"confirm": true` and a catalog `write` operation;
  blocked operations stay blocked. For HTTP OAuth, check the verified request's `intervals:write`
  scope on that tool only, in addition to the baseline `intervals:read` scope. Use an
  [explicit grant](http.md#authorizing-writes) rather than automatic OAuth step-up so read-only
  clients need no write consent. The client or operator must enforce human review because a
  model can set `confirm` itself.
- **Local validation.** Keep the Rust dependency lockfile, including the compatible `rmcp` and
  macro versions. Run the [development checks](../README.md#development) locally. Tests use
  synthetic data, not live credentials, vendor sessions or a public deployment.
- **Snapshot restoration.** This repository starts a new Git history for the restored Rust source.
  The lockfile was regenerated offline with `rmcp` and `rmcp-macros` at 3.7.0. The catalog and
  coverage were regenerated from the [hash-pinned public API document](coverage.md), without
  changing the reviewed operation list.
