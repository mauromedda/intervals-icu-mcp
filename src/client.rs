//! Bounded, single-operation HTTP client for the bundled Intervals.icu catalog.

mod parameters;

use std::{env, time::Duration};

use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{
    Method, Request, RequestBuilder, Response,
    header::{self, HeaderValue},
    multipart::{Form, Part},
};
use serde_json::{Map, Value, json};

const MAX_REQUEST: usize = 4 * 1024 * 1024;
const MAX_RESPONSE: usize = 8 * 1024 * 1024;

pub struct Client {
    #[cfg(test)]
    loopback_port: Option<u16>,
    http: reqwest::Client,
    authorization: HeaderValue,
    secret: String,
}

impl Client {
    /// Resolve credentials at invocation time, not during offline tool discovery.
    pub fn from_env() -> Result<Self> {
        Self::new(
            &env::var("INTERVALS_API_KEY").unwrap_or_default(),
            &env::var("INTERVALS_ACCESS_TOKEN").unwrap_or_default(),
        )
    }

    #[cfg(test)]
    pub(crate) fn for_test(port: u16, token: &str) -> Result<Self> {
        let mut client = Self::new("", token)?;
        client.loopback_port = Some(port);
        Ok(client)
    }

    // Test the production request builder, then reroute only the origin. A test
    // without an injected fixture must never fall back to a real account.
    #[cfg(test)]
    fn loopback_request(&self, mut request: Request) -> Result<Request> {
        let port = self.loopback_port.context("Missing loopback API fixture")?;
        let url = request.url_mut();
        assert_eq!(url.origin().ascii_serialization(), "https://intervals.icu");
        url.set_scheme("http").unwrap();
        url.set_host(Some("127.0.0.1"))?;
        url.set_port(Some(port)).unwrap();
        Ok(request)
    }

    fn new(key: &str, token: &str) -> Result<Self> {
        ensure!(
            key.is_empty() != token.is_empty()
                && key
                    .bytes()
                    .chain(token.bytes())
                    .all(|b| b.is_ascii_graphic()),
            "Set exactly one valid INTERVALS_API_KEY or INTERVALS_ACCESS_TOKEN"
        );
        let (secret, auth) = if key.is_empty() {
            (token, format!("Bearer {token}"))
        } else {
            (
                key,
                format!("Basic {}", STANDARD.encode(format!("API_KEY:{key}"))),
            )
        };
        let mut authorization = HeaderValue::from_str(&auth)
            .map_err(|_| anyhow!("Invalid Intervals.icu credentials"))?;
        authorization.set_sensitive(true);
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|_| anyhow!("Cannot initialize Intervals.icu HTTP client"))?;
        Ok(Self {
            #[cfg(test)]
            loopback_port: None,
            http,
            authorization,
            secret: secret.into(),
        })
    }

    /// `operation` must come from the trusted catalog. Only `args` comes from the caller.
    pub async fn invoke(&self, operation: &Value, args: Value) -> Result<Value> {
        let request = self.request(operation, args)?;
        #[cfg(test)]
        let request = self.loopback_request(request)?;
        self.send(operation, request).await
    }

    fn request(&self, operation: &Value, args: Value) -> Result<Request> {
        let args = args.as_object().context("Expected an arguments object")?;
        ensure!(
            args.keys()
                .all(|k| matches!(k.as_str(), "path" | "query" | "body" | "file" | "confirm")),
            "Only path, query, body, file and confirm arguments are supported"
        );
        let confirm = match args.get("confirm") {
            Some(Value::Bool(b)) => *b,
            None => false,
            _ => bail!("Expected a boolean confirm"),
        };
        let method = match operation["method"].as_str() {
            Some("GET") => Method::GET,
            Some("PUT") => Method::PUT,
            Some("POST") => Method::POST,
            Some("DELETE") => Method::DELETE,
            _ => bail!("Unsupported HTTP method"),
        };
        match operation["access"].as_str() {
            Some("read") => ensure!(
                method == Method::GET && operation["operationId"] != "calcDistanceEtc",
                "Not a read-only operation"
            ),
            Some("write") => ensure!(confirm, "Writes require confirm=true"),
            _ => bail!("Operation is blocked"),
        }
        if method == Method::DELETE {
            ensure!(
                args.get("query").is_none_or(|q| q["others"] != true),
                "Cascading deletes (others=true) are blocked"
            );
        }
        let url = parameters::target(operation, args)?;
        let request = self
            .http
            .request(method, url)
            .header(header::AUTHORIZATION, self.authorization.clone())
            .header(header::ACCEPT_ENCODING, "identity");
        payload(request, operation, args)?
            .build()
            .map_err(|_| anyhow!("Cannot build Intervals.icu request"))
    }

    async fn send(&self, operation: &Value, request: Request) -> Result<Value> {
        let response = self.http.execute(request).await.map_err(network_error)?;
        check_status(&response)?;
        match self.read_body(response).await {
            Err(_) if operation["access"] == "write" => bail!(
                "Cannot process the write response. The change may already be applied; \
                 check Intervals.icu before retrying."
            ),
            result => result,
        }
    }

    async fn read_body(&self, mut response: Response) -> Result<Value> {
        ensure!(
            response
                .headers()
                .get(header::CONTENT_ENCODING)
                .is_none_or(|v| v == "identity"),
            "Unexpected compressed response"
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(network_error)? {
            ensure!(
                bytes.len() + chunk.len() <= MAX_RESPONSE,
                "Response exceeds 8 MiB limit; narrow your request"
            );
            bytes.extend_from_slice(&chunk);
        }
        let mime = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        self.result(&mime, &bytes)
    }

    fn contains_secret(&self, text: &str) -> bool {
        text.contains(&self.secret)
            || self
                .authorization
                .to_str()
                .ok()
                .and_then(|a| a.strip_prefix("Basic "))
                .is_some_and(|encoded| text.contains(encoded))
    }

    fn redact(&self, value: &mut Value) {
        match value {
            Value::Object(object) => {
                object.retain(|key, _| !sensitive_field(key) && !self.contains_secret(key));
                for v in object.values_mut() {
                    self.redact(v);
                }
            }
            Value::Array(values) => {
                for v in values {
                    self.redact(v);
                }
            }
            Value::String(s)
                if self.contains_secret(s)
                    || (s.contains([':', '=', ' ']) && sensitive_field(s)) =>
            {
                *s = "[REDACTED]".to_owned();
            }
            _ => (),
        }
    }

    fn result(&self, mime: &str, data: &[u8]) -> Result<Value> {
        if data.is_empty() {
            return Ok(json!({"data":null}));
        }
        if mime == "application/json"
            || mime.ends_with("+json")
            || (mime.is_empty() && matches!(data.trim_ascii_start().first(), Some(b'[' | b'{')))
        {
            let mut value = serde_json::from_slice(data)
                .map_err(|_| anyhow!("Invalid JSON response from Intervals.icu"))?;
            self.redact(&mut value);
            return Ok(Value::Object(Map::from_iter([("data".into(), value)])));
        }
        let raw = String::from_utf8_lossy(data);
        ensure!(
            !self.contains_secret(&raw) && !sensitive_field(&raw),
            "Withheld response containing possible credentials"
        );
        let mime = match mime {
            "text/csv"
            | "application/csv"
            | "text/plain"
            | "text/xml"
            | "application/xml"
            | "application/gpx+xml"
            | "application/zip"
            | "application/gzip"
            | "application/fit" => mime,
            _ if mime.starts_with("text/") => "text/plain",
            _ => "application/octet-stream",
        };
        if mime.starts_with("text/") || mime.ends_with("xml") || mime == "application/csv" {
            let text =
                std::str::from_utf8(data).map_err(|_| anyhow!("Expected UTF-8 response text"))?;
            Ok(json!({"data":text,"encoding":"text","content_type":mime}))
        } else {
            Ok(json!({"data":STANDARD.encode(data),"encoding":"base64","content_type":mime}))
        }
    }
}

fn sensitive_field(name: &str) -> bool {
    let normalized = name.to_ascii_lowercase().replace(['_', '-', ' ', '.'], "");
    matches!(normalized.as_str(), "auth" | "pwd")
        || [
            "apikey",
            "token",
            "passw",
            "secret",
            "credential",
            "authorization",
            "cookie",
            "sessionid",
            "bearer",
        ]
        .iter()
        .any(|key| normalized.contains(key))
}

fn payload(
    request: RequestBuilder,
    operation: &Value,
    args: &Map<String, Value>,
) -> Result<RequestBuilder> {
    let body = &operation["requestBody"];
    let media = &body["content"];
    let schema = &media["application/json"]["schema"];
    // All six file operations declare a binary JSON property, only three also list multipart.
    if operation["multipart"] == true
        || media.get("multipart/form-data").is_some()
        || schema["properties"]["file"]["format"] == "binary"
    {
        ensure!(
            !args.contains_key("body"),
            "Use file instead of body for uploads"
        );
        let file = args
            .get("file")
            .and_then(Value::as_object)
            .context("Provide file with filename and base64")?;
        ensure!(file.len() == 2, "Expected only filename and base64 in file");
        let name = file
            .get("filename")
            .and_then(Value::as_str)
            .context("Missing filename")?;
        ensure!(
            name.len() <= 128
                && name
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                && !name.contains(".."),
            "Provide a safe filename without directories"
        );
        let encoded = file
            .get("base64")
            .and_then(Value::as_str)
            .context("Missing base64 file data")?;
        ensure!(
            !encoded.is_empty() && encoded.len() <= 4 * MAX_REQUEST.div_ceil(3),
            "Expected nonempty file within 4 MiB limit"
        );
        let data = STANDARD
            .decode(encoded)
            .map_err(|_| anyhow!("Invalid base64 file data"))?;
        ensure!(data.len() <= MAX_REQUEST, "File exceeds 4 MiB limit");
        let part = Part::bytes(data).file_name(name.to_owned());
        return Ok(request.multipart(Form::new().part("file", part)));
    }
    ensure!(
        !args.contains_key("file"),
        "This operation does not accept a file"
    );
    if let Some(value) = args.get("body") {
        ensure!(schema.is_object(), "Unexpected JSON body");
        Ok(request
            .header(header::CONTENT_TYPE, "application/json")
            .body(parameters::json_body(value, schema)?))
    } else {
        ensure!(body["required"] != true, "Missing required JSON body");
        Ok(request)
    }
}

// Reqwest's own error may include a URL with personal data. Do not retain it as a source.
fn network_error(error: reqwest::Error) -> anyhow::Error {
    if error.is_timeout() {
        anyhow!("Intervals.icu request timed out; outcome may be unknown")
    } else {
        anyhow!("Intervals.icu network error; outcome may be unknown")
    }
}

fn check_status(response: &Response) -> Result<()> {
    match response.status().as_u16() {
        200..=299 => Ok(()),
        401 => bail!("HTTP 401: check Intervals.icu credentials"),
        403 => bail!("HTTP 403: check account permissions or token scopes"),
        429 => {
            let retry = response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| {
                    v.parse::<u32>()
                        .ok()
                        .map(|n| format!("{n} seconds"))
                        .or_else(|| {
                            httpdate::parse_http_date(v)
                                .ok()
                                .map(httpdate::fmt_http_date)
                        })
                });
            if let Some(delay) = retry {
                bail!("HTTP 429: rate limited; Retry-After: {delay}");
            }
            bail!("HTTP 429: rate limited")
        }
        status => bail!("Intervals.icu returned HTTP {status}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        thread,
        time::Duration,
    };

    fn basic() -> Client {
        Client::new("test-key", "").unwrap()
    }

    fn path(name: &str) -> Value {
        json!({"name":name,"in":"path","required":true,"schema":{"type":"string"}})
    }

    fn activity() -> Value {
        json!({"operationId":"getActivity","access":"read","method":"GET","path":"/activity/{id}",
            "parameters":[path("id"),{"name":"intervals","in":"query","schema":{"type":"boolean"}}]})
    }

    fn activities() -> Value {
        json!({"operationId":"listActivities","access":"read","method":"GET",
            "path":"/athlete/{id}/activities", "parameters":[path("id"),
              {"name":"oldest","in":"query","required":true,"schema":{"type":"string"}},
              {"name":"newest","in":"query","schema":{"type":"string"}},
              {"name":"limit","in":"query","schema":{"type":"integer","format":"int32"}},
              {"name":"fields","in":"query","schema":{"type":"array","uniqueItems":true,"items":{"type":"string"}}}]})
    }

    fn write(schema: Value) -> Value {
        json!({"operationId":"updateWellnessBulk","access":"write","method":"PUT",
           "path":"/athlete/{id}/wellness-bulk","parameters":[path("id")],
           "requestBody":{"required":true,"content":{"application/json":{"schema":schema}}}})
    }

    fn upload() -> Value {
        let mut op = write(json!({"type":"object","required":["file"],
            "properties":{"file":{"type":"string","format":"binary"}}}));
        op["operationId"] = json!("uploadWellness");
        op["path"] = json!("/athlete/{id}/wellness");
        op["method"] = json!("POST");
        op["multipart"] = json!(true);
        op["requestBody"]
            .as_object_mut()
            .unwrap()
            .remove("required");
        op
    }

    #[test]
    fn env_credentials_and_fixed_origin() {
        for (key, token) in [("", ""), ("test-key", "token"), ("bad\n", ""), ("", "a b")] {
            assert!(Client::new(key, token).is_err());
        }
        let req = basic().request(&activities(), json!({"query":{
            "oldest":"2024-02-29", "newest":"2024-03-01T14:00:00", "fields":["id","name"],"limit":5
        }})).unwrap();
        assert_eq!(
            req.url().as_str(),
            "https://intervals.icu/api/v1/athlete/0/activities?oldest=2024-02-29&newest=2024-03-01T14%3A00%3A00&limit=5&fields=id%2Cname"
        );
        assert_eq!(
            req.headers()["authorization"],
            "Basic QVBJX0tFWTp0ZXN0LWtleQ=="
        );
        assert!(req.headers()["authorization"].is_sensitive());
        assert_eq!(req.headers()["accept-encoding"], "identity");
        let bearer = Client::new("", "bearer-token").unwrap();
        let req = bearer
            .request(
                &activity(),
                json!({"path":{"id":"a b?#"}, "query":{"intervals":false}}),
            )
            .unwrap();
        assert_eq!(
            req.url().as_str(),
            "https://intervals.icu/api/v1/activity/a%20b%3F%23?intervals=false"
        );
        assert_eq!(req.headers()["authorization"], "Bearer bearer-token");
    }

    #[test]
    fn reject_unsafe_arguments_and_traversal() {
        let client = basic();
        for id in [
            "",
            ".",
            "..",
            "..;",
            "i/1",
            "a\\b",
            "i\r\n",
            "%2e%2e",
            "https://example.org",
        ] {
            assert!(
                client
                    .request(&activity(), json!({"path":{"id":id}}))
                    .is_err()
            );
        }
        for args in [
            json!({}),
            json!({"query":[]}),
            json!({"path":{"id":true}}),
            json!({"path":{"id":"i1"}, "headers":{"Authorization":"unknown"}}),
            json!({"path":{"id":"i1"}, "query":{"intervals":"false"}}),
            json!({"path":{"id":"i1"}, "confirm":"true"}),
            json!({"path":{"id":"i1"}, "body":{}}),
            json!({"path":{"id":"i1"}, "file":{}}),
        ] {
            assert!(client.request(&activity(), args).is_err());
        }
        for query in [
            json!({}),
            json!({"oldest":"2023-02-29"}),
            json!({"oldest":"2024-01-01","limit":true}),
            json!({"oldest":"2024-01-01","limit":2147483648_u64}),
            json!({"oldest":"2024-01-01","fields":"id,name"}),
            json!({"oldest":"2024-01-01","fields":["id","id"]}),
            json!({"oldest":"2024-01-01","access_token":"unknown"}),
        ] {
            let error = client
                .request(&activities(), json!({"query":query}))
                .unwrap_err();
            assert!(!format!("{error:?}").contains("unknown"));
        }
    }

    #[test]
    fn athlete_segment_not_other_ids_and_path_arrays() {
        let op = json!({"operationId":"getActivities","method":"GET","access":"read",
            "path":"/athlete/{athleteId}/activities/{ids}","parameters":[path("athleteId"),
                {"in":"path","name":"ids","required":true,"schema":{"type":"array","items":{"type":"string"}}}]});
        let client = basic();
        let req = client
            .request(&op, json!({"path":{"athleteId":0,"ids":["i1","i2"]}}))
            .unwrap();
        assert_eq!(req.url().path(), "/api/v1/athlete/0/activities/i1,i2");
        assert!(
            client
                .request(&op, json!({"path":{"ids":["i1",".."]}}))
                .is_err()
        );
        for athlete in [
            json!(false),
            json!("00"),
            json!("i2"),
            json!(null),
            json!(1),
        ] {
            assert!(
                client
                    .request(&op, json!({"path":{"athleteId":athlete,"ids":["i1"]}}))
                    .is_err()
            );
        }
        let settings = json!({"operationId":"getSettings_1","method":"GET","access":"read",
            "path":"/athlete/{athleteId}/sport-settings/{id}","parameters":[path("athleteId"),path("id")]});
        let req = client
            .request(&settings, json!({"path":{"id":"Run"}}))
            .unwrap();
        assert_eq!(req.url().path(), "/api/v1/athlete/0/sport-settings/Run");
    }

    #[test]
    fn date_paths_and_integer_plan_offsets_follow_the_declared_types() {
        let client = basic();
        let wellness = json!({"operationId":"getRecord","method":"GET","access":"read",
            "path":"/athlete/{id}/wellness/{date}", "parameters":[path("id"),path("date")]});
        for date in ["2024-02-30", "2024-1-01", "2024-01-01T00:00:00"] {
            assert!(
                client
                    .request(&wellness, json!({"path":{"date":date}}))
                    .is_err()
            );
        }
        let req = client
            .request(&wellness, json!({"path":{"date":"2024-02-29"}}))
            .unwrap();
        assert_eq!(req.url().path(), "/api/v1/athlete/0/wellness/2024-02-29");
        let mut plan = write(json!({"$ref":"#/components/schemas/Workout"}));
        plan["parameters"] = json!([path("id"), {"name":"oldest", "in":"query", "required":true,
            "schema":{"type":"integer","format":"int32"}}]);
        assert!(
            client
                .request(
                    &plan,
                    json!({"query":{"oldest":1},"body":{},"confirm":true})
                )
                .is_ok()
        );
    }

    #[test]
    fn attached_format_and_ext_are_distinct_from_query_ext() {
        let events = json!({"operationId":"listEvents","method":"GET","access":"read",
            "path":"/athlete/{id}/events{format}","parameters":[path("id"),path("format"),
            {"in":"query","name":"ext","schema":{"type":"string"}}]});
        let client = basic();
        let req = client
            .request(&events, json!({"query":{"ext":"fit"}}))
            .unwrap();
        assert!(req.url().as_str().ends_with("events?ext=fit"));
        let empty = client
            .request(&events, json!({"path":{"format":""}}))
            .unwrap();
        assert!(empty.url().as_str().ends_with("events"));
        let wellness = json!({"operationId":"listWellnessRecords","method":"GET","access":"read",
            "path":"/athlete/{id}/wellness{ext}","parameters":[path("id"), path("ext")]});
        let empty = client
            .request(&wellness, json!({"path":{"ext":""}}))
            .unwrap();
        assert!(empty.url().as_str().ends_with("wellness"));
        let req = client
            .request(&events, json!({"path":{"format":".csv"}}))
            .unwrap();
        assert!(req.url().as_str().ends_with("events.csv"));
        assert!(
            client
                .request(&events, json!({"path":{"format":".fit"}}))
                .is_err()
        );
        let download = json!({"operationId":"downloadWorkout_1","method":"GET","access":"read",
            "path":"/athlete/{id}/events/{eventId}/download{ext}","parameters":[path("id"),
            {"in":"path","name":"eventId","schema":{"type":"integer"}},path("ext")]});
        let req = client
            .request(&download, json!({"path":{"eventId":7,"ext":"fit"}}))
            .unwrap();
        assert!(req.url().as_str().ends_with("events/7/download.fit"));
        assert!(
            client
                .request(&download, json!({"path":{"eventId":7}}))
                .is_err()
        );
    }

    #[test]
    fn query_filter_objects_and_enum() {
        let curves = json!({"operationId":"listAthletePowerCurves","method":"GET","access":"read",
            "path":"/athlete/{id}/power-curves{ext}","parameters":[path("id"),path("ext"),
              {"name":"type","in":"query","required":true,"schema":{"type":"string","enum":["Ride","Run"]}},
              {"name":"f1","in":"query","schema":{"type":"array","items":{"$ref":"#/components/schemas/ActivityFilter"}}}]});
        let filters = json!([{"field_id":"name","value":"X, Y"}]);
        let client = basic();
        let req = client
            .request(&curves, json!({"query":{"type":"Ride","f1":filters}}))
            .unwrap();
        assert!(req.url().path().ends_with("power-curves"));
        assert_eq!(
            req.url().query_pairs().last().unwrap().1,
            filters.to_string()
        );
        for query in [
            json!({"type":"Bike"}),
            json!({"type":"Ride","f1":[1]}),
            json!({"type":"Ride","f1":[{"a":[{"apiKey":"x"}]}]}),
        ] {
            assert!(client.request(&curves, json!({"query":query})).is_err());
        }
    }

    #[tokio::test]
    async fn policy_is_checked_before_network() {
        let mut calc = json!({"operationId":"calcDistanceEtc","access":"write","method":"GET",
            "path":"/athlete/{id}/gear/{gearId}/calc","parameters":[path("id"),path("gearId")]});
        let args = json!({"path":{"gearId":"bike"},"confirm":true});
        let client = basic();
        assert!(client.request(&calc, args.clone()).is_ok());
        assert!(
            client
                .request(&calc, json!({"path":{"gearId":"bike"}}))
                .is_err()
        );
        for confirm in [json!(1), json!(false), json!("true")] {
            assert!(
                client
                    .request(&calc, json!({"path":{"gearId":"bike"},"confirm":confirm}))
                    .is_err()
            );
        }
        for (method, access) in [
            ("GET", "blocked"),
            ("GET", "read"),
            ("GET", "other"),
            ("POST", "read"),
            ("TRACE", "write"),
        ] {
            calc["method"] = json!(method);
            calc["access"] = json!(access);
            assert!(client.request(&calc, args.clone()).is_err());
        }
        assert!(
            client
                .invoke(&json!({"access":"blocked"}), json!({}))
                .await
                .is_err()
        );
    }

    #[test]
    fn refuse_cascading_deletes_even_when_confirmed() {
        let client = basic();
        for (resource, id) in [("events", "deleteEvent"), ("workouts", "deleteWorkout")] {
            let op = json!({"operationId":id,"access":"write","method":"DELETE",
                "path":format!("/athlete/{{id}}/{resource}/{{item}}"),
                "parameters":[path("id"),{"name":"item","in":"path","schema":{"type":"integer"}},
                    {"name":"others","in":"query","schema":{"type":"boolean"}}]});
            let mut args = json!({"path":{"item":1},"confirm":true,"query":{"others":true}});
            assert!(client.request(&op, args.clone()).is_err());
            args["query"]["others"] = json!(false);
            assert!(client.request(&op, args).is_ok());
        }
    }

    #[test]
    fn json_body_shapes_personal_scope_and_recursive_credentials() {
        let client = basic();
        let object = json!({"$ref":"#/components/schemas/Wellness"});
        let op = write(json!({"type":"array","items":object}));
        let record = json!({"id":"2024-02-29","weight":null});
        for (op, body) in [(op.clone(), json!([record])), (write(object), record)] {
            let req = client
                .request(&op, json!({"body":body,"confirm":true}))
                .unwrap();
            assert_eq!(req.headers()["content-type"], "application/json");
            assert_eq!(
                req.body().unwrap().as_bytes().unwrap(),
                body.to_string().as_bytes()
            );
        }
        assert!(client.request(&op, json!({"confirm":true})).is_err());
        for body in [
            json!({}),
            json!([1]),
            json!([{"athlete_id":"i1"}]),
            json!([{"comments":"a".repeat(4_194_304)}]),
        ] {
            assert!(
                client
                    .request(&op, json!({"confirm":true,"body":body}))
                    .is_err()
            );
        }
        for key in [
            "icu_api_key",
            "icu_friend_invite_token",
            "shareToken",
            "password",
            "client_secret",
            "Authorization",
            "access-token",
            "api.key",
            "pwd",
        ] {
            let body = json!([{"nested":[{key:"server-secret","steps":42}]}]);
            assert!(
                client
                    .request(&op, json!({"confirm":true,"body":body}))
                    .is_err()
            );
            let result = client
                .result("application/json", body.to_string().as_bytes())
                .unwrap();
            assert_eq!(result["data"][0]["nested"][0]["steps"], 42);
            assert!(!result.to_string().contains("server-secret"));
        }
    }

    fn mock_response(response: Vec<u8>) -> (u16, thread::JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&socket);
            let mut length = 0;
            for line in reader.by_ref().lines() {
                let line = line.unwrap().to_lowercase();
                if line.is_empty() {
                    break;
                }
                if let Some(size) = line.strip_prefix("content-length: ") {
                    length = size.parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            if response.is_empty() {
                thread::sleep(Duration::from_millis(200));
            }
            let _ = socket.write_all(&response);
            body
        });
        (port, server)
    }

    // Only tests can swap a built URL. Never contact Intervals.icu, even for a happy path.
    async fn exchange(
        client: &Client,
        operation: &Value,
        mut req: Request,
        response: Vec<u8>,
    ) -> (Result<Value>, Vec<u8>) {
        let (port, server) = mock_response(response);
        *req.url_mut() = format!("http://127.0.0.1:{port}/").parse().unwrap();
        let result = client.send(operation, req).await;
        (result, server.join().unwrap())
    }

    #[tokio::test]
    async fn write_get_warns_on_truncated_success_but_preserves_rate_limits() {
        let op = crate::catalog::get_operation("calcDistanceEtc").unwrap();
        for (response, hint) in [
            (
                "200 OK\r\nContent-Length: 100",
                "check Intervals.icu before retrying",
            ),
            (
                "429 Rate Limited\r\nRetry-After: 12",
                "HTTP 429: rate limited; Retry-After: 12 seconds",
            ),
        ] {
            let (port, server) =
                mock_response(format!("HTTP/1.1 {response}\r\n\r\nprivate").into_bytes());
            let client = Client::for_test(port, "test-token").unwrap();
            let error = client
                .invoke(op, json!({"path":{"gearId":"private"},"confirm":true}))
                .await
                .unwrap_err();
            server.join().unwrap();
            assert!(error.to_string().contains(hint), "{error}");
            assert!(!format!("{error:?}").contains("private"));
        }
    }

    #[tokio::test]
    async fn multipart_even_when_only_json_is_advertised() {
        let op = upload();
        let client = basic();
        let file = json!({"filename":"wellness.csv","base64":"AAEC"});
        let req = client
            .request(&op, json!({"confirm":true,"file":file}))
            .unwrap();
        assert!(
            req.headers()["content-type"]
                .to_str()
                .unwrap()
                .starts_with("multipart/form-data; boundary=")
        );
        let (result, bytes) = exchange(
            &client,
            &op,
            req,
            b"HTTP/1.1 201 Created\r\nContent-Type: application/json\r\n\r\n[1]".to_vec(),
        )
        .await;
        assert_eq!(result.unwrap(), json!({"data":[1]}));
        let body = String::from_utf8(bytes).unwrap();
        assert!(body.contains("name=\"file\"; filename=\"wellness.csv\""));
        assert!(body.contains("\r\n\r\n\x00\x01\x02\r\n"));
        for file in [
            json!({}),
            json!({"filename":"../x","base64":"AAEC"}),
            json!({"filename":"x\n","base64":"AAEC"}),
            json!({"filename":"a","base64":"XX!!"}),
            json!({"filename":"a","base64":""}),
            json!({"filename":"x","base64":"AAAA".repeat(1_398_102)}),
        ] {
            assert!(
                client
                    .request(&op, json!({"confirm":true,"file":file}))
                    .is_err()
            );
        }
        assert!(client.request(&op, json!({"confirm":true})).is_err());
        assert!(
            client
                .request(&op, json!({"confirm":true,"body":{},"file":file}))
                .is_err()
        );
    }

    #[test]
    fn multipart_variants_and_secondary_athlete_parameter() {
        let mut op = upload();
        op["parameters"] =
            json!([path("id"), {"name":"athleteId", "in":"query", "schema":{"type":"string"}}]);
        let client = basic();
        let file = json!({"filename":"workout.fit","base64":"AAEC"});
        let args = json!({"confirm":true,"file":file});
        for (name, explicit) in [
            ("uploadWellness", false),
            ("importWorkoutFile", false),
            ("updateCustomItemImage", false),
            ("uploadActivity", true),
            ("replaceActivityFile", true),
            ("uploadActivityStreamsCSV", true),
        ] {
            op["operationId"] = json!(name);
            if explicit {
                op["requestBody"]["content"]["multipart/form-data"] = json!({});
            }
            let req = client.request(&op, args.clone()).unwrap();
            assert!(
                req.headers()["content-type"]
                    .to_str()
                    .unwrap()
                    .starts_with("multipart/form-data;")
            );
        }
        let mut args = args;
        args["query"] = json!({"athleteId":"i2"});
        assert!(client.request(&op, args.clone()).is_err());
        args["query"]["athleteId"] = json!(0);
        assert!(
            client
                .request(&op, args)
                .unwrap()
                .url()
                .as_str()
                .ends_with("?athleteId=0")
        );
    }

    #[test]
    fn successful_bodies_and_non_json_credentials() {
        let client = basic();
        assert_eq!(
            client.result("application/json", b"null").unwrap(),
            json!({"data":null})
        );
        assert_eq!(
            client.result("text/csv", b"x,y\n1,2").unwrap(),
            json!({"data":"x,y\n1,2","encoding":"text","content_type":"text/csv"})
        );
        assert_eq!(
            client
                .result("application/octet-stream", &[255, 1, 2])
                .unwrap(),
            json!({"data":"/wEC","encoding":"base64","content_type":"application/octet-stream"})
        );
        let bearer = Client::new("", "test-token").unwrap();
        for c in [&client, &bearer] {
            let data = json!({"note":format!("echo {}", c.secret)});
            let result = c
                .result("application/json", data.to_string().as_bytes())
                .unwrap();
            assert!(!result.to_string().contains(&c.secret));
        }
        let json =
            br#"{"notes":["Bearer unsafe", "https://example.invalid/?access_token=unsafe"]}"#;
        let result = client.result("application/json", json).unwrap();
        assert!(!result.to_string().contains("unsafe"));
        for (mime, bytes) in [
            ("text/plain", "test-key"),
            ("text/csv", "shareToken\nunsafe"),
            ("application/json", "unsafe"),
            ("application/octet-stream", "\0QVBJX0tFWTp0ZXN0LWtleQ=="),
        ] {
            let error = client.result(mime, bytes.as_bytes()).unwrap_err();
            assert!(!format!("{error:?}").contains(bytes));
        }
    }

    #[tokio::test]
    async fn bounded_streams_and_safe_status_errors() {
        let client = basic();
        let op = activity();
        let request = || {
            client
                .request(&op, json!({"path":{"id":"private"}}))
                .unwrap()
        };
        let read = async |bytes| exchange(&client, &op, request(), bytes).await.0;
        let result = read(b"HTTP/1.1 204 No Content\r\n\r\n".to_vec()).await;
        assert_eq!(result.unwrap(), json!({"data":null}));
        for status in [302, 307, 400, 401, 403, 429, 500] {
            let response = format!(
                "HTTP/1.1 {status} unsafe\r\nLocation: /unsafe\r\nRetry-After: 12\r\n\r\nunsafe"
            );
            let result = read(response.into_bytes()).await;
            let error = format!("{:?}", result.unwrap_err());
            assert!(error.contains(&status.to_string()));
            assert!(!error.contains("unsafe") && !error.contains("private"));
            if status == 429 {
                assert!(error.contains("12"));
            }
        }
        let bad_header = b"HTTP/1.1 429 Rate Limited\r\nRetry-After: private\r\n\r\n".to_vec();
        let result = read(bad_header).await;
        assert_eq!(result.unwrap_err().to_string(), "HTTP 429: rate limited");
        let encoded = b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\n\r\nunsafe".to_vec();
        let result = read(encoded).await;
        assert!(result.unwrap_err().to_string().contains("compressed"));
        let mut bytes = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
        bytes.extend(vec![b'x'; 8_388_609]);
        let result = read(bytes).await;
        assert_eq!(
            result.unwrap_err().to_string(),
            "Response exceeds 8 MiB limit; narrow your request"
        );
        let invalid = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\nprivate".to_vec();
        let result = read(invalid).await;
        assert_eq!(
            result.unwrap_err().to_string(),
            "Invalid JSON response from Intervals.icu"
        );
        let mut req = request();
        *req.timeout_mut() = Some(Duration::from_millis(50));
        let (result, _) = exchange(&client, &op, req, vec![]).await;
        assert!(result.unwrap_err().to_string().contains("timed out"));
    }
}
