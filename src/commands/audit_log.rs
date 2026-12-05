use crate::client::ClickUpClient;
use crate::commands::auth::resolve_token;
use crate::commands::workspace::resolve_workspace;
use crate::error::CliError;
use crate::output::OutputConfig;
use crate::Cli;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum AuditLogCommands {
    /// Query audit logs (Enterprise only, v3)
    Query {
        /// Log category: auth-and-security (most common), custom-fields,
        /// hierarchy-activity, user-activity, agent-settings-activity, other-activity
        #[arg(long)]
        applicability: String,
        /// Filter by event type, e.g. USER_LOGIN, TASK_CREATED, ROLE_CHANGE (case-insensitive)
        #[arg(long = "event-type")]
        event_type: Option<String>,
        /// Filter by event status: success, failed, warn, skipped, started,
        /// completed, error, system_error (case-insensitive)
        #[arg(long = "event-status")]
        event_status: Option<String>,
        /// Filter by user ID (repeat for multiple)
        #[arg(long = "user-id")]
        user_id: Vec<String>,
        /// Filter by user email (repeat for multiple)
        #[arg(long = "user-email")]
        user_email: Vec<String>,
        /// Start time (Unix timestamp in milliseconds), maps to filter.startTime
        #[arg(long)]
        start_time: Option<i64>,
        /// End time (Unix timestamp in milliseconds), maps to filter.endTime
        #[arg(long)]
        end_time: Option<i64>,
        /// Max rows per page (pagination.pageRows, at least 1)
        #[arg(long, value_parser = clap::value_parser!(i64).range(1..))]
        page_rows: Option<i64>,
        /// Cursor timestamp (pagination.pageTimestamp)
        #[arg(long)]
        page_timestamp: Option<i64>,
        /// Page direction (pagination.pageDirection): before (older, the usual
        /// choice) or after (newer). NEXT/PREVIOUS are accepted as aliases.
        #[arg(long)]
        page_direction: Option<String>,
    },
}

/// `applicability` values from ClickUp's v3 audit-log spec.
pub const APPLICABILITY_VALUES: &[&str] = &[
    "auth-and-security",
    "custom-fields",
    "hierarchy-activity",
    "user-activity",
    "agent-settings-activity",
    "other-activity",
];

/// `filter.eventStatus` values from ClickUp's v3 audit-log spec.
pub const EVENT_STATUS_VALUES: &[&str] = &[
    "success",
    "failed",
    "warn",
    "skipped",
    "started",
    "completed",
    "error",
    "system_error",
];

/// Normalise and validate `applicability`. Earlier releases documented
/// WORKSPACE/TEAMS/USERS, which the API rejects (#161), so the value is
/// checked locally against the spec enum before any request is sent.
pub fn normalize_applicability(raw: &str) -> Result<String, String> {
    let v = raw.trim().to_ascii_lowercase().replace('_', "-");
    if APPLICABILITY_VALUES.contains(&v.as_str()) {
        Ok(v)
    } else {
        Err(format!(
            "Invalid applicability '{}'. Valid: {}",
            raw,
            APPLICABILITY_VALUES.join(", ")
        ))
    }
}

/// Normalise and validate `filter.eventStatus` (spec values are lowercase).
pub fn normalize_event_status(raw: &str) -> Result<String, String> {
    let v = raw.trim().to_ascii_lowercase();
    if EVENT_STATUS_VALUES.contains(&v.as_str()) {
        Ok(v)
    } else {
        Err(format!(
            "Invalid event status '{}'. Valid: {}",
            raw,
            EVENT_STATUS_VALUES.join(", ")
        ))
    }
}

/// `filter.eventType` values are upper snake case (USER_LOGIN, TASK_CREATED…).
/// The enum keeps growing, so only the case is normalised here.
pub fn normalize_event_type(raw: &str) -> String {
    raw.trim().to_ascii_uppercase()
}

/// Normalise `pagination.pageDirection` to the spec's `before`/`after`.
/// NEXT (newer) and PREVIOUS (older) from earlier releases map onto them.
pub fn normalize_page_direction(raw: &str) -> Result<String, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "before" | "previous" | "prev" => Ok("before".into()),
        "after" | "next" => Ok("after".into()),
        _ => Err(format!(
            "Invalid page direction '{}'. Valid: before (older), after (newer)",
            raw
        )),
    }
}

// ── Response shape (#59) ────────────────────────────────────────────────
//
// ClickUp's v3 spec documents no response schema for this endpoint
// (`200: application/json: {}`), and it has never been checked against a
// live Enterprise workspace. The CLI and the MCP tool therefore read the
// response tolerantly, through the same helpers.

/// Response keys that may hold the event array, in priority order. A bare
/// array response is accepted too.
pub const ITEMS_KEYS: &[&str] = &["data", "events", "auditLogs", "audit_logs", "logs"];

/// Per-event fields that may hold the event time, in priority order.
pub const TIMESTAMP_KEYS: &[&str] = &["eventTime", "timestamp", "createdAt", "created_at", "date"];

/// The event time in Unix ms: a number, a numeric string or an RFC 3339
/// string under any of [`TIMESTAMP_KEYS`].
pub fn event_timestamp(item: &serde_json::Value) -> Option<i64> {
    TIMESTAMP_KEYS.iter().find_map(|key| match item.get(*key)? {
        serde_json::Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        serde_json::Value::String(s) => s.trim().parse::<i64>().ok().or_else(|| {
            s.trim()
                .parse::<jiff::Timestamp>()
                .ok()
                .map(|t| t.as_millisecond())
        }),
        _ => None,
    })
}

/// The next request's `pagination.pageTimestamp` after `page`. The spec says
/// "the timestamp of the last row on the previous page" but not how a page is
/// sorted, so for a known direction the page's oldest (`before`) or newest
/// (`after`) event time is used, which is the last row when the page is
/// sorted in walk order. With no direction the last row's time is used.
pub fn page_boundary(page: &[serde_json::Value], direction: Option<&str>) -> Option<i64> {
    match direction {
        Some("before") => page.iter().filter_map(event_timestamp).min(),
        Some("after") => page.iter().filter_map(event_timestamp).max(),
        _ => page.last().and_then(event_timestamp),
    }
}

/// Filter values the spec types as `string[]` (`userId`, `userEmail`): an
/// array or a single value, with numbers sent as strings.
pub fn string_list(value: Option<&serde_json::Value>) -> Vec<serde_json::Value> {
    let one = |v: &serde_json::Value| match v {
        serde_json::Value::String(s) => Some(serde_json::Value::String(s.clone())),
        serde_json::Value::Number(n) => Some(serde_json::Value::String(n.to_string())),
        _ => None,
    };
    match value {
        Some(serde_json::Value::Array(items)) => items.iter().filter_map(one).collect(),
        Some(v) => one(v).into_iter().collect(),
        None => Vec::new(),
    }
}

/// Table columns. `eventTime` is filled from whichever time field the event
/// carries (see [`with_event_time`]).
const AUDIT_LOG_FIELDS: &[&str] = &["id", "eventType", "eventStatus", "userId", "eventTime"];

/// Give each event an `eventTime` (Unix ms) when it has none but carries its
/// time under another [`TIMESTAMP_KEYS`] field, so the table column is filled.
fn with_event_time(mut items: Vec<serde_json::Value>) -> Vec<serde_json::Value> {
    for item in &mut items {
        if item.get("eventTime").is_none() {
            if let (Some(t), Some(obj)) = (event_timestamp(item), item.as_object_mut()) {
                obj.insert("eventTime".into(), serde_json::json!(t));
            }
        }
    }
    items
}

pub async fn execute(command: AuditLogCommands, cli: &Cli) -> Result<(), CliError> {
    let token = resolve_token(cli)?;
    let client = ClickUpClient::from_cli(&token, cli)?;
    let output = OutputConfig::from_cli(&cli.output, &cli.fields, cli.no_header, cli.quiet);

    match command {
        AuditLogCommands::Query {
            applicability,
            event_type,
            event_status,
            user_id,
            user_email,
            start_time,
            end_time,
            page_rows,
            page_timestamp,
            page_direction,
        } => {
            let to_err = |message: String| CliError::ClientError { message, status: 0 };
            let applicability = normalize_applicability(&applicability).map_err(to_err)?;
            let event_status = event_status
                .as_deref()
                .map(normalize_event_status)
                .transpose()
                .map_err(to_err)?;
            let event_type = event_type.as_deref().map(normalize_event_type);
            let page_direction_owned = page_direction
                .as_deref()
                .map(normalize_page_direction)
                .transpose()
                .map_err(to_err)?;

            let team_id = resolve_workspace(cli)?;
            let path = format!("/v3/workspaces/{}/auditlogs", team_id);

            // The static portion of the pagination block (pageRows + direction)
            // is passed through unchanged on every iteration; pageTimestamp
            // is what the walker advances.
            let mut extra_pagination = serde_json::Map::new();
            if let Some(n) = page_rows {
                extra_pagination.insert("pageRows".into(), serde_json::Value::Number(n.into()));
            }
            if let Some(d) = &page_direction_owned {
                extra_pagination.insert("pageDirection".into(), serde_json::json!(d));
            }

            let logs = crate::commands::pagination::walk_body(
                cli,
                &client,
                &path,
                ITEMS_KEYS,
                || {
                    let mut body = serde_json::json!({ "applicability": applicability });
                    let mut filter = serde_json::Map::new();
                    if let Some(t) = &event_type {
                        filter.insert("eventType".into(), serde_json::json!(t));
                    }
                    if let Some(s) = &event_status {
                        filter.insert("eventStatus".into(), serde_json::json!(s));
                    }
                    if !user_id.is_empty() {
                        filter.insert("userId".into(), serde_json::json!(user_id));
                    }
                    if !user_email.is_empty() {
                        filter.insert("userEmail".into(), serde_json::json!(user_email));
                    }
                    if let Some(s) = start_time {
                        filter.insert("startTime".into(), serde_json::json!(s));
                    }
                    if let Some(e) = end_time {
                        filter.insert("endTime".into(), serde_json::json!(e));
                    }
                    if !filter.is_empty() {
                        body["filter"] = serde_json::Value::Object(filter);
                    }
                    body
                },
                extra_pagination,
                page_timestamp,
                |page| page_boundary(page, page_direction_owned.as_deref()),
            )
            .await?;

            if cli.output == "json" {
                println!("{}", serde_json::to_string_pretty(&logs).unwrap());
                return Ok(());
            }

            output.print_items(&with_event_time(logs), AUDIT_LOG_FIELDS, "id");
            Ok(())
        }
    }
}
