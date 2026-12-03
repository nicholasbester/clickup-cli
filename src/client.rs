use crate::auth_token::AuthToken;
use crate::error::CliError;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::time::{sleep, Duration};

// Encode a single query value without allowing delimiters to change the URL.
pub(crate) fn encode_query_value(value: &str) -> String {
    value
        .bytes()
        .flat_map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                vec![byte as char]
            }
            _ => format!("%{:02X}", byte).chars().collect(),
        })
        .collect()
}

/// Encode a single URL path segment (e.g. a tag name) so `/`, `#`, `?`,
/// spaces and other reserved characters cannot change the request path.
pub(crate) fn encode_path_segment(s: &str) -> String {
    encode_query_value(s)
}

/// Appended to errors from writes whose outcome is unknown (5xx or timeout).
const WRITE_STATE_UNKNOWN: &str = " (the request was not retried: ClickUp may already have applied this change, so check its current state before repeating it)";

/// Whether a request can be replayed after a 5xx without risking a
/// duplicated side effect.
fn is_replayable(method: &reqwest::Method) -> bool {
    matches!(*method, reqwest::Method::GET | reqwest::Method::HEAD)
}

/// Whether a failed send may have delivered the request: anything except a
/// failure to connect or to build the request leaves a write's outcome unknown.
fn may_have_reached_server(e: &reqwest::Error) -> bool {
    !e.is_connect() && !e.is_builder()
}

/// Body and query keys whose values are secrets and must never appear in a
/// dry-run plan, at any nesting depth (whole-key match, case-insensitive).
const SECRET_KEYS: &[&str] = &[
    "client_secret",
    "password",
    "access_token",
    "refresh_token",
    "token",
    "api_key",
    "secret",
    "authorization",
];

const REDACTED: &str = "[REDACTED]";

/// Whether `key` names a secret. `redact_code` adds the single-use OAuth
/// authorization `code` (only a secret on `/v2/oauth/token`).
fn is_secret_key(key: &str, redact_code: bool) -> bool {
    SECRET_KEYS.iter().any(|k| key.eq_ignore_ascii_case(k))
        || (redact_code && key.eq_ignore_ascii_case("code"))
}

/// Whether `path` is the OAuth code exchange, whose `code` is a secret.
fn is_oauth_token_path(path: &str) -> bool {
    let p = request_path(path);
    let p = p.split(';').next().unwrap_or(&p);
    // Decode so an encoded spelling (`/v2/oauth/%74oken`) still matches.
    crate::commands::api::percent_decode(p)
        .trim_end_matches('/')
        .eq_ignore_ascii_case("/v2/oauth/token")
}

/// A reqwest error for the user without its URL (which may carry secret
/// query values), plus its cause chain (refused, timed out, DNS, ...).
fn describe_transport_error(e: reqwest::Error) -> String {
    let e = e.without_url();
    let mut message = e.to_string();
    let mut source = std::error::Error::source(&e);
    while let Some(cause) = source {
        message.push_str(": ");
        message.push_str(&cause.to_string());
        source = cause.source();
    }
    message
}

/// Replace secret values (e.g. the OAuth `client_secret`) anywhere in a
/// planned body. For the OAuth code exchange (`/v2/oauth/token`) the
/// single-use authorization `code` is redacted too.
fn redact_secrets(mut body: serde_json::Value, path: &str) -> serde_json::Value {
    redact_value(&mut body, is_oauth_token_path(path));
    body
}

/// Redact the values of secret query parameters in `path` (same keys and
/// rules as the body), so a planned URL never carries them.
fn redact_query(path: &str) -> String {
    let Some((base, query)) = path.split_once('?') else {
        return path.to_string();
    };
    let redact_code = is_oauth_token_path(path);
    let parts: Vec<String> = query
        .split('&')
        .map(|pair| match pair.split_once('=') {
            // `token[]` / `token[0]` style keys name the same parameter.
            Some((key, _)) if is_secret_key(key.split('[').next().unwrap_or(key), redact_code) => {
                format!("{}={}", key, REDACTED)
            }
            _ => pair.to_string(),
        })
        .collect();
    format!("{}?{}", base, parts.join("&"))
}

fn redact_value(value: &mut serde_json::Value, redact_code: bool) {
    match value {
        serde_json::Value::Object(obj) => {
            for (key, v) in obj.iter_mut() {
                if is_secret_key(key, redact_code) {
                    *v = serde_json::Value::String(REDACTED.into());
                } else {
                    redact_value(v, redact_code);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                redact_value(item, redact_code);
            }
        }
        _ => {}
    }
}

/// The request path without its query string, used to tell the user which
/// IDs a 404 refers to.
fn request_path(path: &str) -> String {
    path.split('?').next().unwrap_or(path).to_string()
}

/// What the client does with a write (any request that is not a read) when
/// dry-run is on. Reads always run so lookups still resolve.
#[derive(Clone, Default)]
pub enum DryRun {
    /// Writes are sent normally.
    #[default]
    Off,
    /// CLI: print each planned write as one JSON line on stdout and suppress
    /// the command's normal result rendering.
    Print,
    /// MCP: collect planned writes so the server can return them as the
    /// tool result (stdout is the JSON-RPC channel there).
    Collect(Arc<Mutex<Vec<serde_json::Value>>>),
}

/// Placeholder URL returned for an upload skipped by dry-run, so multi-step
/// commands (`doc embed-image`) can still plan their follow-up request.
pub const DRY_RUN_UPLOAD_URL_PREFIX: &str = "dry-run://attachment/";

pub struct ClickUpClient {
    http: reqwest::Client,
    base_url: String,
    /// `None` sends no `Authorization` header (`without_token`).
    token: Option<reqwest::header::HeaderValue>,
    rate_limit_remaining: Arc<AtomicU64>,
    rate_limit_reset: Arc<AtomicU64>,
    read_only: bool,
    dry_run: DryRun,
    timeout: Duration,
}

/// ClickUp's production API base URL (`CLICKUP_API_URL` overrides it).
pub const DEFAULT_API_BASE_URL: &str = "https://api.clickup.com/api";

/// The scheme://host[:port] of `base_url` when it is not ClickUp's
/// production API (path and trailing slash ignored), else `None`.
pub fn non_default_origin(base_url: &str) -> Option<String> {
    let origin = |u: &url::Url| {
        (
            u.scheme().to_string(),
            u.host_str().map(str::to_ascii_lowercase),
            u.port_or_known_default(),
        )
    };
    let default = url::Url::parse(DEFAULT_API_BASE_URL).expect("valid default URL");
    match url::Url::parse(base_url) {
        Ok(u) if origin(&u) == origin(&default) => None,
        Ok(u) => Some(match (u.host_str(), u.port()) {
            (Some(host), Some(port)) => format!("{}://{}:{}", u.scheme(), host, port),
            (Some(host), None) => format!("{}://{}", u.scheme(), host),
            _ => base_url.to_string(),
        }),
        Err(_) => Some(base_url.to_string()),
    }
}

/// Path of ClickUp's OAuth code exchange.
pub const OAUTH_TOKEN_PATH: &str = "/v2/oauth/token";
/// Cap on the token-exchange response body (it only carries one token).
const MAX_OAUTH_TOKEN_RESPONSE: usize = 65536;

impl ClickUpClient {
    /// Build a client honouring the global `--timeout`, `--read-only` and
    /// `--dry-run` flags (env vars already folded in by `Cli::resolve_globals`).
    pub fn from_cli(token: &AuthToken, cli: &crate::Cli) -> Result<Self, CliError> {
        Ok(Self::new(token, cli.timeout)?.with_cli_modes(cli))
    }

    /// Like `from_cli`, but sends no `Authorization` header. Only for the
    /// OAuth code exchange, which the client id/secret authenticate.
    pub fn unauthenticated_from_cli(cli: &crate::Cli) -> Result<Self, CliError> {
        Ok(Self::unauthenticated(cli.timeout)?.with_cli_modes(cli))
    }

    /// A client that sends no `Authorization` header (OAuth code exchange).
    pub fn unauthenticated(timeout_secs: u64) -> Result<Self, CliError> {
        Self::build(None, timeout_secs)
    }

    fn with_cli_modes(self, cli: &crate::Cli) -> Self {
        let client = self.with_read_only(cli.read_only);
        if cli.dry_run {
            client.with_dry_run(DryRun::Print)
        } else {
            client
        }
    }

    /// Refuse every write before it is sent (reads still run).
    pub fn with_read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    /// Plan writes instead of sending them (reads still run).
    pub fn with_dry_run(mut self, dry_run: DryRun) -> Self {
        self.dry_run = dry_run;
        self
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub fn is_dry_run(&self) -> bool {
        !matches!(self.dry_run, DryRun::Off)
    }

    /// Drain the writes collected in `DryRun::Collect` mode.
    pub fn take_dry_run_plan(&self) -> Vec<serde_json::Value> {
        match &self.dry_run {
            DryRun::Collect(plan) => std::mem::take(&mut *plan.lock().unwrap()),
            _ => Vec::new(),
        }
    }

    /// Gate a write before it is sent. Returns `Ok(None)` to proceed,
    /// `Ok(Some(response))` when dry-run intercepted it (the synthetic
    /// response is returned to the caller instead), or an error in read-only
    /// mode. Headers (and so the token) are never part of a plan entry.
    /// `body` is only evaluated when a plan entry is actually built, so a
    /// live write pays nothing for it.
    /// Under --read-only, refuse a write before anything else happens.
    fn refuse_if_read_only(&self, method: &reqwest::Method, path: &str) -> Result<(), CliError> {
        if self.read_only {
            return Err(CliError::ClientError {
                message: format!(
                    "Refusing {} {}: read-only mode is on (--read-only / CLICKUP_READ_ONLY); no write was sent",
                    method,
                    request_path(path)
                ),
                status: 0,
            });
        }
        Ok(())
    }

    fn gate_write(
        &self,
        method: &reqwest::Method,
        path: &str,
        body: impl FnOnce() -> serde_json::Value,
        synthetic: serde_json::Value,
    ) -> Result<Option<serde_json::Value>, CliError> {
        self.refuse_if_read_only(method, path)?;
        let entry = || {
            serde_json::json!({
                "method": method.as_str(),
                "url": format!("{}{}", self.base_url, redact_query(path)),
                "body": redact_secrets(body(), path),
            })
        };
        match &self.dry_run {
            DryRun::Off => Ok(None),
            DryRun::Print => {
                println!("{}", entry());
                crate::output::record_dry_run_write();
                Ok(Some(synthetic))
            }
            DryRun::Collect(plan) => {
                let entry = entry();
                plan.lock().unwrap().push(entry);
                Ok(Some(synthetic))
            }
        }
    }

    pub fn new(token: &AuthToken, timeout_secs: u64) -> Result<Self, CliError> {
        Self::build(Some(token.header()?), timeout_secs)
    }

    fn build(
        token: Option<reqwest::header::HeaderValue>,
        timeout_secs: u64,
    ) -> Result<Self, CliError> {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(timeout_secs))
            .build()
            .map_err(|e| CliError::ClientError {
                message: format!("Failed to create HTTP client: {}", e),
                status: 0,
            })?;
        let base_url =
            std::env::var("CLICKUP_API_URL").unwrap_or_else(|_| DEFAULT_API_BASE_URL.to_string());
        Ok(Self {
            http,
            base_url,
            token,
            rate_limit_remaining: Arc::new(AtomicU64::new(100)),
            rate_limit_reset: Arc::new(AtomicU64::new(0)),
            read_only: false,
            dry_run: DryRun::Off,
            timeout: Duration::from_secs(timeout_secs),
        })
    }

    fn update_rate_limits(&self, headers: &reqwest::header::HeaderMap) {
        if let Some(remaining) = headers.get("X-RateLimit-Remaining") {
            if let Ok(val) = remaining.to_str().unwrap_or("0").parse::<u64>() {
                self.rate_limit_remaining.store(val, Ordering::Relaxed);
            }
        }
        if let Some(reset) = headers.get("X-RateLimit-Reset") {
            if let Ok(val) = reset.to_str().unwrap_or("0").parse::<u64>() {
                self.rate_limit_reset.store(val, Ordering::Relaxed);
            }
        }
    }

    async fn parse_success_response(
        resp: reqwest::Response,
        status: u16,
    ) -> Result<serde_json::Value, CliError> {
        if status == 204 {
            return Ok(serde_json::json!({}));
        }

        let body_text = resp.text().await.map_err(|e| CliError::ClientError {
            message: format!(
                "Failed to read response body: {}",
                describe_transport_error(e)
            ),
            status,
        })?;

        if body_text.trim().is_empty() {
            return Ok(serde_json::json!({}));
        }

        serde_json::from_str(&body_text).map_err(|e| CliError::ClientError {
            message: format!("Failed to parse response: {}", e),
            status,
        })
    }

    async fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<serde_json::Value, CliError> {
        // Only reads are safe to replay after a 5xx: ClickUp may have applied
        // a write before failing the response, so retrying POST/PUT/PATCH/
        // DELETE can create duplicate tasks, comments, or time entries (#161).
        // 429 is still retried for every method — the request was rejected
        // before it was processed.
        let replayable = is_replayable(&method);
        self.request_with(method, path, body, replayable).await
    }

    async fn request_with(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&serde_json::Value>,
        replayable: bool,
    ) -> Result<serde_json::Value, CliError> {
        // `replayable` doubles as "this is a read": GETs and read-only
        // queries such as the audit-log POST run under --read-only and
        // --dry-run; everything else is gated.
        if !replayable {
            let plan_body = || body.cloned().unwrap_or(serde_json::Value::Null);
            if let Some(synthetic) =
                self.gate_write(&method, path, plan_body, serde_json::json!({}))?
            {
                return Ok(synthetic);
            }
        }
        let url = format!("{}{}", self.base_url, path);
        let max_retries = 3;

        for attempt in 0..=max_retries {
            let mut req = self
                .http
                .request(method.clone(), &url)
                .header("Content-Type", "application/json");
            // No token means an unauthenticated call (`without_token`).
            if let Some(token) = &self.token {
                req = req.header("Authorization", token);
            }

            if let Some(b) = body {
                req = req.json(b);
            }

            let resp = req.send().await.map_err(|e| {
                let reached = may_have_reached_server(&e);
                // reqwest's message embeds the full URL; show the path with
                // secret query values redacted instead.
                let mut message = format!(
                    "Request failed for {}: {}",
                    redact_query(path),
                    describe_transport_error(e)
                );
                if !replayable && reached {
                    message.push_str(WRITE_STATE_UNKNOWN);
                }
                CliError::ClientError { message, status: 0 }
            })?;

            let status = resp.status().as_u16();
            self.update_rate_limits(resp.headers());

            if (200..300).contains(&status) {
                return Self::parse_success_response(resp, status).await;
            }

            // Retry on 429 — wait for rate limit reset, retry once
            if status == 429 && attempt == 0 {
                let reset = self.rate_limit_reset.load(Ordering::Relaxed);
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs();
                let wait = if reset > now { reset - now } else { 1 };
                eprintln!("Rate limited. Waiting {} seconds...", wait);
                sleep(Duration::from_secs(wait)).await;
                continue;
            }

            // Retry on 5xx with exponential backoff
            if (500..=599).contains(&status) && replayable && attempt < max_retries {
                let wait = 1u64 << attempt; // 1, 2, 4 seconds
                eprintln!("Server error ({}). Retrying in {}s...", status, wait);
                sleep(Duration::from_secs(wait)).await;
                continue;
            }

            // No retry — return error
            let body_text = resp.text().await.unwrap_or_default();
            let body_json: Option<serde_json::Value> = serde_json::from_str(&body_text).ok();

            let message = body_json
                .as_ref()
                .and_then(|v| {
                    v.get("err")
                        .or_else(|| v.get("message"))
                        .and_then(|e| e.as_str())
                        .map(String::from)
                })
                .unwrap_or_else(|| {
                    if body_text.is_empty() {
                        format!("HTTP {}", status)
                    } else {
                        // Limit body size in error message. Slice by chars,
                        // not bytes, so a multibyte UTF-8 codepoint at the
                        // 200-byte boundary can't panic this branch.
                        let truncated = if body_text.chars().count() > 200 {
                            let head: String = body_text.chars().take(200).collect();
                            format!("{}...", head)
                        } else {
                            body_text
                        };
                        format!("HTTP {}: {}", status, truncated)
                    }
                });

            return match status {
                401 => Err(CliError::AuthError { message }),
                403 => Err(CliError::Forbidden { message }),
                404 => Err(CliError::NotFound {
                    message,
                    resource_id: request_path(path),
                }),
                429 => Err(CliError::RateLimited {
                    message,
                    retry_after: None,
                }),
                500..=599 if !replayable => Err(CliError::ServerError {
                    message: format!("{}{}", message, WRITE_STATE_UNKNOWN),
                }),
                500..=599 => Err(CliError::ServerError { message }),
                _ => Err(CliError::ClientError { message, status }),
            };
        }

        Err(CliError::ServerError {
            message: "Max retries exceeded".into(),
        })
    }

    /// Send any method through the shared transport (auth, timeout, retry
    /// policy, read-only, dry-run). Used by the raw `api` escape hatch.
    pub async fn send(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<serde_json::Value, CliError> {
        self.request(method, path, body).await
    }

    pub async fn get(&self, path: &str) -> Result<serde_json::Value, CliError> {
        self.request(reqwest::Method::GET, path, None).await
    }

    pub async fn post(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value, CliError> {
        self.request(reqwest::Method::POST, path, Some(body)).await
    }

    /// POST a read-only query (e.g. the audit-log search). Unlike `post`,
    /// it is retried after a 5xx like a GET, and its errors carry no
    /// "change may have been applied" warning.
    pub async fn post_read(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value, CliError> {
        self.request_with(reqwest::Method::POST, path, Some(body), true)
            .await
    }

    pub async fn put(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value, CliError> {
        self.request(reqwest::Method::PUT, path, Some(body)).await
    }

    pub async fn delete(&self, path: &str) -> Result<serde_json::Value, CliError> {
        self.request(reqwest::Method::DELETE, path, None).await
    }

    pub async fn patch(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value, CliError> {
        self.request(reqwest::Method::PATCH, path, Some(body)).await
    }

    pub async fn delete_with_body(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value, CliError> {
        self.request(reqwest::Method::DELETE, path, Some(body))
            .await
    }

    pub async fn upload_file(
        &self,
        path: &str,
        file_path: &std::path::Path,
    ) -> Result<serde_json::Value, CliError> {
        self.upload_file_with_fields(path, file_path, &[]).await
    }

    /// Like `upload_file`, plus extra text parts (e.g. the v3 attachment
    /// endpoint's optional `filename` override).
    pub async fn upload_file_with_fields(
        &self,
        path: &str,
        file_path: &std::path::Path,
        fields: &[(&str, String)],
    ) -> Result<serde_json::Value, CliError> {
        let url = format!("{}{}", self.base_url, path);
        let file_name = file_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();
        // Refuse under --read-only before touching the file, so the user
        // sees the read-only error rather than an unrelated IO error.
        self.refuse_if_read_only(&reqwest::Method::POST, path)?;
        let file_bytes = tokio::fs::read(file_path)
            .await
            .map_err(CliError::IoError)?;
        // Plans describe the file, never its bytes, plus any extra text
        // parts (secret-named ones are redacted like body keys).
        let plan_body = || {
            let mut multipart = serde_json::json!({
                "field": "attachment",
                "file_name": file_name,
                "size_bytes": file_bytes.len(),
            });
            if !fields.is_empty() {
                let extra: serde_json::Map<String, serde_json::Value> = fields
                    .iter()
                    .map(|(name, value)| (name.to_string(), serde_json::json!(value)))
                    .collect();
                multipart["fields"] = serde_json::Value::Object(extra);
            }
            serde_json::json!({ "multipart": multipart })
        };
        let synthetic = serde_json::json!({
            "url": format!("{}{}", DRY_RUN_UPLOAD_URL_PREFIX, encode_path_segment(&file_name)),
        });
        if let Some(synthetic) =
            self.gate_write(&reqwest::Method::POST, path, plan_body, synthetic)?
        {
            return Ok(synthetic);
        }
        let part = reqwest::multipart::Part::bytes(file_bytes).file_name(file_name);
        let mut form = reqwest::multipart::Form::new().part("attachment", part);
        for (name, value) in fields {
            form = form.text(name.to_string(), value.clone());
        }

        let mut req = self.http.post(&url);
        if let Some(token) = &self.token {
            req = req.header("Authorization", token);
        }
        let resp = req.multipart(form).send().await.map_err(|e| {
            let reached = may_have_reached_server(&e);
            let mut message = format!(
                "Upload failed for {}: {}",
                redact_query(path),
                describe_transport_error(e)
            );
            if reached {
                message.push_str(WRITE_STATE_UNKNOWN);
            }
            CliError::ClientError { message, status: 0 }
        })?;

        let status = resp.status().as_u16();
        self.update_rate_limits(resp.headers());

        if (200..300).contains(&status) {
            return Self::parse_success_response(resp, status).await;
        }

        let body_text = resp.text().await.unwrap_or_default();
        let message = serde_json::from_str::<serde_json::Value>(&body_text)
            .ok()
            .and_then(|v| v.get("err").and_then(|e| e.as_str()).map(String::from))
            .unwrap_or_else(|| format!("HTTP {}", status));

        Err(match status {
            401 => CliError::AuthError { message },
            404 => CliError::NotFound {
                message,
                resource_id: request_path(path),
            },
            429 => CliError::RateLimited {
                message,
                retry_after: None,
            },
            500..=599 => CliError::ServerError {
                message: format!("{}{}", message, WRITE_STATE_UNKNOWN),
            },
            _ => CliError::ClientError { message, status },
        })
    }

    /// Exchange an OAuth authorization code for an access token
    /// (`POST /v2/oauth/token`). The one exchange path for `auth login`,
    /// `auth oauth-token` and MCP `clickup_auth_oauth_token`:
    ///
    /// - gated like any write: `--read-only` refuses, `--dry-run` plans it
    ///   (with `client_secret` and `code` redacted) and returns `{}`;
    /// - sends no `Authorization` header (the body authenticates it);
    /// - never retried (a code is single-use) and never follows redirects
    ///   (a 307/308 would resend the secret to another location);
    /// - error messages carry only the HTTP status, never the response body,
    ///   which could echo the submitted secret or code;
    /// - the response body is capped at 64 KiB.
    pub async fn oauth_token_exchange(
        &self,
        client_id: &str,
        client_secret: &str,
        code: &str,
    ) -> Result<serde_json::Value, CliError> {
        let body = serde_json::json!({
            "client_id": client_id,
            "client_secret": client_secret,
            "code": code,
        });
        let path = OAUTH_TOKEN_PATH;
        if let Some(synthetic) = self.gate_write(
            &reqwest::Method::POST,
            path,
            || body.clone(),
            serde_json::json!({}),
        )? {
            return Ok(synthetic);
        }
        let fail = |message: String| CliError::ClientError { message, status: 0 };
        if let Some(origin) = non_default_origin(&self.base_url) {
            eprintln!(
                "warning: the API base URL is {}, not https://api.clickup.com: the OAuth client secret and code will be sent there",
                origin
            );
        }
        let http = reqwest::Client::builder()
            .timeout(self.timeout)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .map_err(|e| fail(format!("Failed to create HTTP client: {}", e)))?;
        let mut resp = http
            .post(format!("{}{}", self.base_url, path))
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                fail(format!(
                    "OAuth token exchange failed: {}. The code was not retried; authorize again to get a new one.",
                    describe_transport_error(e)
                ))
            })?;
        let status = resp.status().as_u16();
        self.update_rate_limits(resp.headers());
        if !(200..300).contains(&status) {
            // Provider error bodies can echo the submitted secret or code.
            return Err(CliError::OAuthExchange {
                message: format!(
                    "OAuth token exchange failed (HTTP {}). The code was not retried.",
                    status
                ),
                status,
            });
        }
        if resp
            .content_length()
            .is_some_and(|n| n > MAX_OAUTH_TOKEN_RESPONSE as u64)
        {
            return Err(fail("OAuth token response too large".into()));
        }
        let mut raw = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| {
            fail(format!(
                "Could not read OAuth token response: {}",
                describe_transport_error(e)
            ))
        })? {
            if raw.len() + chunk.len() > MAX_OAUTH_TOKEN_RESPONSE {
                return Err(fail("OAuth token response too large".into()));
            }
            raw.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&raw).map_err(|_| {
            fail("Invalid OAuth token response (expected JSON with access_token)".into())
        })
    }

    /// Override the base URL. Used in tests to point at a mock server.
    pub fn with_base_url(mut self, base_url: &str) -> Self {
        self.base_url = base_url.to_string();
        self
    }
}
