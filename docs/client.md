# HTTP client contract

The server initializes `Client::from_env()` on demand for upstream tools. Discovery needs
neither a connection nor credentials. Once initialized, the server and its clones share the
configured athlete's client and connection pool. Separate servers do not share clients, and
MCP caller permissions are checked per request. Restart after changing upstream credentials.

`client.invoke(&operation, args).await` returns an `anyhow::Result`. `operation` is trusted
bundled catalog metadata, never model input. For `listActivities`, for example, `args` could be:

```json
{"query":{"oldest":"2024-02-29","fields":["id","name"],"limit":10}}
```

## Decisions and limits

- Configure exactly one nonempty `INTERVALS_API_KEY` (Basic username `API_KEY`) or
  `INTERVALS_ACCESS_TOKEN` (Bearer). No runtime URL, proxy, header or redirect options.
  The only target is `https://intervals.icu/api/v1`.
- `read` permits only GET. Every `write`, including the `calcDistanceEtc` GET, requires
  JSON `"confirm": true` on that call. Confirmation cannot override blocked operations or
  cascading deletes (`others=true`). Use the catalog's access policy: the client cannot infer
  ownership from arbitrary resource IDs or filter followed athletes out of an upstream collection.
- Only `path`, `query`, `body`, `file` and `confirm` are accepted. `path` and `query` are
  objects. The athlete segment defaults to `0` and cannot be changed; explicit athlete-ID
  fields must likewise identify `0`. Other IDs retain their declared types. Use local ISO
  dates (`2024-02-29`), or local date-times (`2024-02-29T13:00:00`) for ranges supporting
  them. Plan offsets declared as integers remain integers.
- Supply scalar arrays as JSON arrays; the client joins them with commas. Object arrays
  referencing `ActivityFilter` are sent as a compact JSON query value. This encoding is an
  assumption; upstream does not specify it. Honor the catalog's required-parameter flags.
  For `findBestEfforts`, supply `query.stream` and at least one of `query.duration` (integer)
  or `query.distance` (number).
- Omit an attached `path.ext` or `path.format` (or use `""`) for normal JSON lists. Use
  `".csv"` for CSV. Workout downloads instead require `zwo`, `mrc`, `erg` or `fit` (with or
  without the dot). `listEvents` uses `path.format` for CSV and a separate `query.ext` for
  workout conversion, the latter **without** a dot.
- `body` is a JSON object or array (4 MiB serialized). A referenced DTO must be an object;
  the operation metadata does not include full DTO definitions. Intervals.icu does field-level
  validation of those DTOs. Credential fields are rejected recursively.
- For `uploadActivity`, `replaceActivityFile`, `uploadActivityStreamsCSV`, `uploadWellness`,
  `importWorkoutFile` and `updateCustomItemImage`, use `file` **instead of** `body`, e.g.
  `{"filename":"wellness.csv","base64":"YWJj"}`. The file is in memory only, standard
  base64, 1 byte to 4 MiB decoded. Use an ASCII filename starting with a letter/digit, then
  letters/digits or `._-`, no `..`, up to 128 characters. All six use a multipart `file` part:
  the public schema lists a binary JSON property even where it omits multipart media types.
- One request, 30-second timeout, no automatic retries, 8 MiB streamed response limit.
  HTTP content compression is disabled; ZIP/GZIP files sent as payloads are distinct from
  HTTP compression. On timeout or network failure a write's outcome can be **unknown**.
  Even if a successful write's response is too large, malformed or interrupted, the change
  may already have taken effect. Check Intervals.icu before retrying. Error messages omit
  URLs, upstream messages and raw bodies.
- On both transports a serialized MCP tool result is limited to **15 MiB**, leaving 1 MiB
  for the JSON-RPC envelope, request ID and newline under rmcp's 16 MiB stdio limit.
  This counts both structured JSON and its escaped text copy. Even a 6 MiB binary download
  exceeds the limit after base64 encoding and duplication. Oversized results return a tool
  error, not truncated data. Narrow reads or request fewer fields. A write may already have
  taken effect; check Intervals.icu before retrying.
- Any 2xx is accepted. JSON returns `{"data": ...}` including arrays and null. Empty bodies
  return `{"data":null}`. UTF-8 text and CSV return `{"data":"...","content_type":"text/csv",
  "encoding":"text"}`; other bytes use `"encoding":"base64"`. Unrecognized media types are
  normalized. Sensitive JSON keys are removed, credential echoes masked and suspicious
  non-JSON responses withheld. This is not a scanner for arbitrary secrets in files,
  archives or notes; all returned training and wellness data remains private.

Source: [Intervals.icu API v1.0.0, public OpenAPI](https://intervals.icu/api/v1/docs), SHA-256
`e42e866b5eb5da6469c9c442c8abdc48112e48e9d4afeaa6dd572ce74ea743d9`.
Tests use synthetic operations and a loopback HTTP fixture only. No live account, upload,
filter serialization or download format was verified against an authenticated API.
