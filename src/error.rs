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
    #[error("{message}")]
    RateLimited {
        message: String,
        retry_after: Option<u64>,
    },
    #[error("{message}")]
    ServerError { message: String },
    #[error("{0}")]
    ConfigError(String),
    #[error("{message}")]
    BranchDetect { message: String, hint: String },
    /// The OAuth code exchange was answered with a non-2xx status. The code
    /// is single-use, so the hint is to authorize again, not to retry.
    #[error("{message}")]
    OAuthExchange { message: String, status: u16 },
    #[error("{0}")]
    IoError(#[from] std::io::Error),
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
            CliError::ServerError { message } => CliError::ServerError {
                message: f(message),
            },
            CliError::ConfigError(message) => CliError::ConfigError(f(message)),
            CliError::BranchDetect { message, hint } => CliError::BranchDetect {
                message: f(message),
                hint,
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
        if output_mode == "json" {
            let json = serde_json::json!({
                "error": true,
                "message": self.to_string(),
                "exit_code": self.exit_code(),
                "hint": self.hint(),
            });
            eprintln!("{}", serde_json::to_string_pretty(&json).unwrap());
        } else {
            eprintln!("Error: {}", self);
            if let Some(status) = self.status() {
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
            CliError::ServerError { .. } => Some(500),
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
            CliError::ServerError { .. } => {
                Some("ClickUp server error. Try again in a few seconds; after a failed write, first check whether the change was applied.".into())
            }
            CliError::ConfigError(_) => {
                Some("Run 'clickup-cli setup' for a personal token or 'clickup-cli auth login' for OAuth".into())
            }
            CliError::BranchDetect { hint, .. } => Some(hint.clone()),
            CliError::OAuthExchange { .. } => Some(
                "Authorization codes are single-use: run 'clickup-cli auth login' again, or get a new code before repeating 'auth oauth-token'".into(),
            ),
            _ => None,
        }
    }
}
