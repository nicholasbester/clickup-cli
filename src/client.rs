use crate::error::CliError;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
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

/// The request path without its query string, used to tell the user which
/// IDs a 404 refers to.
fn request_path(path: &str) -> String {
    path.split('?').next().unwrap_or(path).to_string()
}

pub struct ClickUpClient {
    http: reqwest::Client,
    base_url: String,
    token: String,
    rate_limit_remaining: Arc<AtomicU64>,
    rate_limit_reset: Arc<AtomicU64>,
}

impl ClickUpClient {
    pub fn new(token: &str, timeout_secs: u64) -> Result<Self, CliError> {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(timeout_secs))
            .build()
            .map_err(|e| CliError::ClientError {
                message: format!("Failed to create HTTP client: {}", e),
                status: 0,
            })?;
        let base_url = std::env::var("CLICKUP_API_URL")
            .unwrap_or_else(|_| "https://api.clickup.com/api".to_string());
        Ok(Self {
            http,
            base_url,
            token: token.to_string(),
            rate_limit_remaining: Arc::new(AtomicU64::new(100)),
            rate_limit_reset: Arc::new(AtomicU64::new(0)),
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
            message: format!("Failed to read response body: {}", e),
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
        let url = format!("{}{}", self.base_url, path);
        let max_retries = 3;

        for attempt in 0..=max_retries {
            let mut req = self
                .http
                .request(method.clone(), &url)
                .header("Content-Type", "application/json");
            // An empty token means an unauthenticated call (`without_token`).
            if !self.token.is_empty() {
                req = req.header("Authorization", &self.token);
            }

            if let Some(b) = body {
                req = req.json(b);
            }

            let resp = req.send().await.map_err(|e| {
                let mut message = format!("Request failed: {}", e);
                if !replayable && may_have_reached_server(&e) {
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
        let file_bytes = tokio::fs::read(file_path)
            .await
            .map_err(CliError::IoError)?;
        let part = reqwest::multipart::Part::bytes(file_bytes).file_name(file_name);
        let mut form = reqwest::multipart::Form::new().part("attachment", part);
        for (name, value) in fields {
            form = form.text(name.to_string(), value.clone());
        }

        let resp = self
            .http
            .post(&url)
            .header("Authorization", &self.token)
            .multipart(form)
            .send()
            .await
            .map_err(|e| {
                let mut message = format!("Upload failed: {}", e);
                if may_have_reached_server(&e) {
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

    /// A copy of this client that sends no `Authorization` header, for the
    /// OAuth code exchange (`POST /v2/oauth/token`), which is authenticated
    /// by the client id/secret in its body rather than by a token.
    pub fn without_token(&self) -> Self {
        Self {
            http: self.http.clone(),
            base_url: self.base_url.clone(),
            token: String::new(),
            rate_limit_remaining: Arc::new(AtomicU64::new(100)),
            rate_limit_reset: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Override the base URL. Used in tests to point at a mock server.
    pub fn with_base_url(mut self, base_url: &str) -> Self {
        self.base_url = base_url.to_string();
        self
    }
}
