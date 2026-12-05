use thiserror::Error;

#[derive(Error, Debug)]
pub enum CliError {
    #[error("{message}")]
    ClientError { message: String, status: u16 },
    #[error("{message}")]
    AuthError { message: String },
    #[error("{message}")]
    Forbidden { message: String },
    #[error("{message}")]
    NotFound {
        message: String,
        resource_id: String,
    },
    /// `Display` (used by MCP tool errors) appends the retry delay when known.
    #[error("{message}{}", retry_suffix(.retry_after))]
    RateLimited {
        message: String,
        retry_after: Option<u64>,
    },
    /// A 5xx response (`status` is the real code), or no usable response
    /// such as a request timeout (`status` is `None`). `Display` (used by MCP
    /// tool errors) appends the status when known.
    #[error("{}", server_display(.message, .status))]
    ServerError {
        message: String,
        status: Option<u16>,
    },
    #[error("{0}")]
    ConfigError(String),
    #[error("{message}")]
    BranchDetect { message: String, hint: String },
    /// A command-line usage error (unknown flag, missing argument) reported
    /// as JSON: clap's first line as the message, its tip, usage and help
    /// lines as the hint (#195). Exit 1.
    #[error("{message}")]
    Usage { message: String, hint: String },
    /// A config file that exists but cannot be read or parsed. `malformed`
    /// marks invalid TOML / non-UTF-8, which setup and login may replace.
    #[error("{message}")]
    ConfigFile {
        message: String,
        hint: String,
        malformed: bool,
    },
    /// The OAuth code exchange was answered with a non-2xx status. The code
    /// is single-use, so the hint is to authorize again, not to retry.
    #[error("{message}")]
    OAuthExchange { message: String, status: u16 },
    #[error("{0}")]
    IoError(#[from] std::io::Error),
}

fn retry_suffix(retry_after: &Option<u64>) -> String {
    retry_after
        .map(|s| format!(" (retry after {} seconds)", s))
        .unwrap_or_default()
}

/// `message (HTTP 502)`; when the message ends with the write-state warning,
/// the status goes before it: `message (HTTP 502) (the request was not ...)`.
fn server_display(message: &str, status: &Option<u16>) -> String {
    let Some(status) = status else {
        return message.to_string();
    };
    let warning = crate::client::WRITE_STATE_UNKNOWN;
    match message.strip_suffix(warning) {
        Some(head) => format!("{} (HTTP {}){}", head, status, warning),
        None => format!("{} (HTTP {})", message, status),
    }
}

impl CliError {
    /// The same error (same variant, so the same exit code and status) with
    /// its message rewritten by `f`.
    pub fn map_message(self, f: impl FnOnce(String) -> String) -> CliError {
        match self {
            CliError::ClientError { message, status } => CliError::ClientError {
                message: f(message),
                status,
            },
            CliError::AuthError { message } => CliError::AuthError {
                message: f(message),
            },
            CliError::Forbidden { message } => CliError::Forbidden {
                message: f(message),
            },
            CliError::NotFound {
                message,
                resource_id,
            } => CliError::NotFound {
                message: f(message),
                resource_id,
            },
            CliError::RateLimited {
                message,
                retry_after,
            } => CliError::RateLimited {
                message: f(message),
                retry_after,
            },
            CliError::ServerError { message, status } => CliError::ServerError {
                message: f(message),
                status,
            },
            CliError::ConfigError(message) => CliError::ConfigError(f(message)),
            CliError::BranchDetect { message, hint } => CliError::BranchDetect {
                message: f(message),
                hint,
            },
            CliError::Usage { message, hint } => CliError::Usage {
                message: f(message),
                hint,
            },
            CliError::ConfigFile {
                message,
                hint,
                malformed,
            } => CliError::ConfigFile {
                message: f(message),
                hint,
                malformed,
            },
            CliError::OAuthExchange { message, status } => CliError::OAuthExchange {
                message: f(message),
                status,
            },
            CliError::IoError(e) => CliError::ClientError {
                message: f(e.to_string()),
                status: 0,
            },
        }
    }

    /// The message without the status / retry suffix that `Display` adds;
    /// the CLI prints those as separate lines or JSON fields.
    pub fn message(&self) -> String {
        match self {
            CliError::RateLimited { message, .. } | CliError::ServerError { message, .. } => {
                message.clone()
            }
            other => other.to_string(),
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            CliError::ClientError { .. } => 1,
            CliError::AuthError { .. } => 2,
            CliError::Forbidden { .. } => 2,
            CliError::NotFound { .. } => 3,
            CliError::RateLimited { .. } => 4,
            CliError::ServerError { .. } => 5,
            CliError::ConfigError(_) => 1,
            CliError::BranchDetect { .. } => 1,
            CliError::Usage { .. } => 1,
            CliError::ConfigFile { .. } => 1,
            CliError::OAuthExchange { status, .. } => match status {
                401 | 403 => 2,
                404 => 3,
                429 => 4,
                500..=599 => 5,
                _ => 1,
            },
            CliError::IoError(_) => 1,
        }
    }

    pub fn print(&self, output_mode: &str) {
        if crate::output::is_json_mode(output_mode) {
            let mut json = serde_json::json!({
                "error": true,
                "message": self.message(),
                "exit_code": self.exit_code(),
                "hint": self.hint(),
            });
            // Status 0 marks "no HTTP response", not a status.
            if let Some(status) = self.status().filter(|s| *s != 0) {
                json["status"] = serde_json::json!(status);
            }
            // One line, like the JSON-mode notes before it (#195), so every
            // stderr line parses as JSON.
            eprintln!("{}", json);
        } else {
            eprintln!("Error: {}", self.message());
            if let Some(status) = self.status().filter(|s| *s != 0) {
                eprintln!("  Status:  {}", status);
            }
            if let Some(hint) = self.hint() {
                eprintln!("  Hint:    {}", hint);
            }
        }
    }

    pub fn status(&self) -> Option<u16> {
        match self {
            CliError::ClientError { status, .. } => Some(*status),
            CliError::AuthError { .. } => Some(401),
            CliError::Forbidden { .. } => Some(403),
            CliError::NotFound { .. } => Some(404),
            CliError::RateLimited { .. } => Some(429),
            CliError::ServerError { status, .. } => *status,
            CliError::OAuthExchange { status, .. } => Some(*status),
            _ => None,
        }
    }

    pub fn hint(&self) -> Option<String> {
        match self {
            CliError::AuthError { .. } => {
                Some("Check your token; run 'clickup-cli setup' for personal tokens or 'clickup-cli auth login' to reauthorize OAuth".into())
            }
            CliError::Forbidden { .. } => Some(
                "This feature may require a higher ClickUp plan (Business+, Enterprise)".into(),
            ),
            CliError::NotFound { resource_id, .. } => Some(if resource_id.is_empty() {
                "Check the ID, or use --custom-task-id if using a custom task ID".to_string()
            } else if resource_id.starts_with('/') {
                // The client records the request path, which carries every
                // ID the request referenced. The custom-task-id advice only
                // applies to task endpoints.
                if resource_id.contains("/task/") || resource_id.contains("/tasks/") {
                    format!(
                        "Check the IDs in '{}', or use --custom-task-id if using a custom task ID",
                        resource_id
                    )
                } else {
                    format!("Check the IDs in '{}'", resource_id)
                }
            } else {
                format!(
                    "Check the ID '{}', or use --custom-task-id if using a custom task ID",
                    resource_id
                )
            }),
            CliError::RateLimited { retry_after, .. } => {
                retry_after.map(|s| format!("Rate limited. Retry after {} seconds", s))
            }
            CliError::ServerError { status: None, .. } => {
                Some("No usable response from ClickUp (the request timed out or the response was incomplete). --timeout applies to each attempt: try again or raise it; after a failed write, first check whether the change was applied.".into())
            }
            CliError::ServerError { .. } => {
                Some("ClickUp server error. Try again in a few seconds; after a failed write, first check whether the change was applied.".into())
            }
            CliError::ConfigError(_) => {
                Some("Run 'clickup-cli setup' for a personal token or 'clickup-cli auth login' for OAuth".into())
            }
            CliError::BranchDetect { hint, .. } => Some(hint.clone()),
            CliError::Usage { hint, .. } => Some(hint.clone()).filter(|h| !h.is_empty()),
            CliError::ConfigFile { hint, .. } => Some(hint.clone()),
            CliError::OAuthExchange { .. } => Some(
                "Authorization codes are single-use: run 'clickup-cli auth login' again, or get a new code before repeating 'auth oauth-token'".into(),
            ),
            _ => None,
        }
    }
}
