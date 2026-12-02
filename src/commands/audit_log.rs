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
        /// Max rows per page (pagination.pageRows)
        #[arg(long)]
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

const AUDIT_LOG_FIELDS: &[&str] = &["id", "eventType", "userId", "createdAt"];

pub async fn execute(command: AuditLogCommands, cli: &Cli) -> Result<(), CliError> {
    let token = resolve_token(cli)?;
    let client = ClickUpClient::new(&token, cli.timeout)?;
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
            if let Some(d) = page_direction_owned {
                extra_pagination.insert("pageDirection".into(), serde_json::Value::String(d));
            }

            let logs = crate::commands::pagination::walk_body(
                cli,
                &client,
                &path,
                &["data", "audit_logs"],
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
                        filter.insert(
                            "userId".into(),
                            serde_json::Value::Array(
                                user_id
                                    .iter()
                                    .cloned()
                                    .map(serde_json::Value::String)
                                    .collect(),
                            ),
                        );
                    }
                    if !user_email.is_empty() {
                        filter.insert(
                            "userEmail".into(),
                            serde_json::Value::Array(
                                user_email
                                    .iter()
                                    .cloned()
                                    .map(serde_json::Value::String)
                                    .collect(),
                            ),
                        );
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
                |item| {
                    for key in ["eventTime", "timestamp", "date"] {
                        if let Some(v) = item.get(key) {
                            if let Some(n) = v.as_i64() {
                                return Some(n);
                            }
                            if let Some(s) = v.as_str() {
                                if let Ok(n) = s.parse::<i64>() {
                                    return Some(n);
                                }
                            }
                        }
                    }
                    None
                },
            )
            .await?;

            if cli.output == "json" {
                println!("{}", serde_json::to_string_pretty(&logs).unwrap());
                return Ok(());
            }

            output.print_items(&logs, AUDIT_LOG_FIELDS, "id");
            Ok(())
        }
    }
}
