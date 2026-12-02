//! `api METHOD PATH`: raw escape hatch for endpoints (or request shapes) the
//! typed commands do not cover. It goes through the same client as every
//! other command, so auth, `--timeout`, the GET-only retry policy,
//! `--read-only` and `--dry-run` all apply.

use crate::client::{encode_query_value, ClickUpClient};
use crate::commands::auth::resolve_token;
use crate::error::CliError;
use crate::Cli;
use clap::Args;

#[derive(Args)]
pub struct ApiArgs {
    /// HTTP method: GET, POST, PUT, PATCH or DELETE
    pub method: String,
    /// Path relative to the API base, e.g. /v2/team or /api/v3/workspaces/123/docs
    pub path: String,
    /// JSON request body (also @file, @- for stdin)
    #[arg(long, value_parser = crate::input::resolve_value_arg)]
    pub body: Option<String>,
    /// Query parameter as key=value (value is percent-encoded). Repeatable
    #[arg(long = "query", value_name = "KEY=VALUE")]
    pub query: Vec<String>,
}

fn invalid(message: impl Into<String>) -> CliError {
    CliError::ClientError {
        message: message.into(),
        status: 0,
    }
}

/// Parse an HTTP method name (case-insensitive) into one of the five verbs
/// the ClickUp API uses.
pub fn parse_method(raw: &str) -> Result<reqwest::Method, CliError> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "GET" => Ok(reqwest::Method::GET),
        "POST" => Ok(reqwest::Method::POST),
        "PUT" => Ok(reqwest::Method::PUT),
        "PATCH" => Ok(reqwest::Method::PATCH),
        "DELETE" => Ok(reqwest::Method::DELETE),
        other => Err(invalid(format!(
            "Unsupported method '{}'. Valid: GET, POST, PUT, PATCH, DELETE",
            other
        ))),
    }
}

/// Validate a user-supplied API path and return it relative to the client
/// base URL (which already ends in `/api`). Accepts `/v2/...`, `/v3/...`,
/// `/api/v2/...` and `/api/v3/...`; rejects absolute URLs, query strings,
/// fragments, `..` segments, whitespace and control characters so the
/// request can only ever reach the configured ClickUp API host.
pub fn normalize_path(raw: &str) -> Result<String, CliError> {
    let hint =
        "PATH must be relative to the API base and start with /v2/ or /api/v3/ (e.g. /v2/team)";
    if raw.contains("://") || raw.starts_with("//") {
        return Err(invalid(format!(
            "Absolute URLs are not accepted: '{}'. {}",
            raw, hint
        )));
    }
    let path = raw.strip_prefix("/api").unwrap_or(raw);
    if !(path.starts_with("/v2/") || path.starts_with("/v3/")) {
        return Err(invalid(format!("Invalid API path '{}'. {}", raw, hint)));
    }
    if path.contains(['?', '#']) {
        return Err(invalid(format!(
            "Invalid API path '{}': pass query parameters with --query KEY=VALUE",
            raw
        )));
    }
    if path
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return Err(invalid(format!(
            "Invalid API path '{}': whitespace, control characters and backslashes are not allowed (percent-encode them)",
            raw
        )));
    }
    if path.split('/').any(|seg| seg == ".." || seg == ".") {
        return Err(invalid(format!(
            "Invalid API path '{}': '.' and '..' segments are not allowed",
            raw
        )));
    }
    Ok(path.to_string())
}

/// Build the `?k=v&...` suffix. Keys are kept verbatim (ClickUp uses
/// `statuses[]`-style keys) but may not contain URL delimiters; values are
/// percent-encoded.
pub fn build_query<S: AsRef<str>>(pairs: &[(S, S)]) -> Result<String, CliError> {
    let mut parts = Vec::with_capacity(pairs.len());
    for (key, value) in pairs {
        let key = key.as_ref();
        if key.is_empty()
            || key
                .chars()
                .any(|c| matches!(c, '&' | '=' | '?' | '#' | '%' | '+') || c.is_whitespace())
        {
            return Err(invalid(format!(
                "Invalid query key '{}': it must be non-empty and contain no &, =, ?, #, %, + or whitespace",
                key
            )));
        }
        parts.push(format!("{}={}", key, encode_query_value(value.as_ref())));
    }
    Ok(if parts.is_empty() {
        String::new()
    } else {
        format!("?{}", parts.join("&"))
    })
}

/// Parse `--body` as JSON.
pub fn parse_body(raw: &str) -> Result<serde_json::Value, CliError> {
    serde_json::from_str(raw).map_err(|e| invalid(format!("--body is not valid JSON: {}", e)))
}

pub async fn execute(args: ApiArgs, cli: &Cli) -> Result<(), CliError> {
    let method = parse_method(&args.method)?;
    let path = normalize_path(&args.path)?;
    let pairs: Vec<(String, String)> = args
        .query
        .iter()
        .map(|q| {
            q.split_once('=')
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .ok_or_else(|| invalid(format!("--query '{}' must be KEY=VALUE", q)))
        })
        .collect::<Result<_, _>>()?;
    let query = build_query(&pairs)?;
    let body = args.body.as_deref().map(parse_body).transpose()?;
    if body.is_some() && method == reqwest::Method::GET {
        return Err(invalid("--body is not allowed with GET"));
    }

    let token = resolve_token(cli)?;
    let client = ClickUpClient::from_cli(&token, cli)?;
    let resp = client
        .send(method, &format!("{}{}", path, query), body.as_ref())
        .await?;

    if crate::output::results_suppressed() {
        return Ok(());
    }
    if cli.output == "json-compact" {
        println!("{}", serde_json::to_string(&resp).unwrap());
    } else {
        // json, and table/csv/tsv (a raw response has no fixed columns).
        println!("{}", serde_json::to_string_pretty(&resp).unwrap());
    }
    Ok(())
}
