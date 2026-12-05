#![recursion_limit = "512"]
pub mod auth_token;
pub mod client;
pub mod commands;
pub mod config;
pub mod credentials;
pub mod dates;
pub mod error;
pub mod git;
pub mod input;
pub mod markdown_ops;
pub mod mcp;
pub mod models;
pub mod output;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "clickup-cli", version, about = "CLI for the ClickUp API")]
pub struct Cli {
    /// API token (overrides config file)
    #[arg(long, global = true)]
    pub token: Option<String>,

    /// Kind of the --token value (defaults to personal; never inferred from its prefix)
    #[arg(long, global = true, value_enum, requires = "token")]
    pub token_kind: Option<auth_token::TokenKind>,

    /// Workspace ID (overrides config default)
    #[arg(long, global = true)]
    pub workspace: Option<String>,

    /// Output format: table, json, json-compact, csv, tsv.
    /// Default: CLICKUP_OUTPUT env, then `[defaults] output` in config, then table
    #[arg(long = "output", global = true, value_name = "MODE")]
    pub output_flag: Option<String>,

    /// The resolved output mode (`--output` > CLICKUP_OUTPUT > project
    /// config > global config > `table`), filled in by `resolve_globals`.
    #[arg(skip = String::from("table"))]
    pub output: String,

    /// Print each write request (method, URL, body) as a JSON line instead of
    /// sending it; reads still run so lookups resolve. Also CLICKUP_DRY_RUN=1.
    /// Covers ClickUp API requests only, not local file writes (setup, agent-config inject)
    #[arg(long, global = true)]
    pub dry_run: bool,

    /// Refuse every write request before it is sent (exit 1); reads and the typed
    /// audit-log query still run (a raw `api` POST is refused even to that endpoint).
    /// Also CLICKUP_READ_ONLY=1. For `mcp serve`, also limits tools to the read profile.
    /// Covers ClickUp API requests only, not local file writes (setup, agent-config inject)
    #[arg(long, global = true)]
    pub read_only: bool,

    /// Comma-separated list of fields to display
    #[arg(long, global = true)]
    pub fields: Option<String>,

    /// Omit table header row
    #[arg(long, global = true)]
    pub no_header: bool,

    /// Fetch all pages
    #[arg(long, global = true)]
    pub all: bool,

    /// Cap total results
    #[arg(long, global = true)]
    pub limit: Option<usize>,

    /// Manual page selection (v2 page-based endpoints)
    #[arg(long, global = true)]
    pub page: Option<u32>,

    /// Opaque cursor from a previous response (v3 cursor-based endpoints).
    /// Use with chat-* and doc list commands.
    #[arg(long, global = true)]
    pub cursor: Option<String>,

    /// Only print IDs, one per line
    #[arg(short, long, global = true)]
    pub quiet: bool,

    /// HTTP timeout in seconds (at least 1)
    #[arg(long, global = true, default_value = "30", value_parser = clap::value_parser!(u64).range(1..))]
    pub timeout: u64,

    #[command(subcommand)]
    pub command: Commands,
}

/// Whether a boolean env var is set to a truthy value (1/true/yes/on).
pub fn env_flag(var: &str) -> bool {
    matches!(
        std::env::var(var)
            .ok()
            .map(|v| v.trim().to_ascii_lowercase())
            .as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

impl Cli {
    /// Fold env vars and config defaults into the global flags. Call once
    /// after parsing, before dispatch.
    pub fn resolve_globals(&mut self) -> Result<(), error::CliError> {
        self.dry_run |= env_flag("CLICKUP_DRY_RUN");
        self.read_only |= env_flag("CLICKUP_READ_ONLY");
        let warn = !self.reports_config_itself();
        self.output = resolve_output_with(self.output_flag.as_deref(), warn)?;
        Ok(())
    }

    /// Commands that report a broken config themselves (`status`, `mcp
    /// serve`), repair or replace it (`setup`, `auth login`/`logout`), or do
    /// not need it (`completions`, `agent-config`): the `[defaults] output`
    /// lookup stays quiet for them.
    fn reports_config_itself(&self) -> bool {
        matches!(
            self.command,
            Commands::Status
                | Commands::Completions { .. }
                | Commands::Setup(_)
                | Commands::AgentConfig { .. }
                | Commands::Mcp { .. }
                | Commands::Auth {
                    command: commands::auth::AuthCommands::Login(_)
                        | commands::auth::AuthCommands::Logout
                }
        )
    }
}

/// Resolve the output mode: `--output` > CLICKUP_OUTPUT > project
/// `.clickup.toml` > global config > `table`. An unknown `--output` value is
/// an error (exit 1); an unknown value from CLICKUP_OUTPUT or a config file
/// only prints a one-line warning naming its source and falls back to
/// `table`, so a stale environment or config never breaks every command.
pub fn resolve_output(flag: Option<&str>) -> Result<String, error::CliError> {
    resolve_output_with(flag, true)
}

/// The output mode to report an invalid `--output` value in: the mode
/// CLICKUP_OUTPUT or the config would give without the flag (#195), so an
/// agent that asked for JSON elsewhere still gets a JSON error.
pub fn output_mode_without_flag() -> String {
    resolve_output_with(None, false).unwrap_or_else(|_| "table".to_string())
}

/// The output mode for an argument-parsing (usage) error, when clap could
/// not build a [`Cli`]: the last `--output MODE` / `--output=MODE` before
/// any `--` in `args` (program name excluded), else a non-empty
/// CLICKUP_OUTPUT, else `table`. The config is not read here.
pub fn prescan_output_mode<I, S>(args: I) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    let mut found = None;
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        let arg = arg.as_ref().to_string_lossy().into_owned();
        if arg == "--" {
            break;
        }
        if arg == "--output" {
            if let Some(v) = iter.next() {
                found = Some(v.as_ref().to_string_lossy().into_owned());
            }
        } else if let Some(v) = arg.strip_prefix("--output=") {
            found = Some(v.to_string());
        }
    }
    found
        .or_else(|| {
            std::env::var("CLICKUP_OUTPUT")
                .ok()
                .filter(|v| !v.trim().is_empty())
        })
        .map(|v| v.trim().to_string())
        .unwrap_or_else(|| "table".to_string())
}

/// `resolve_output`; `warn_unreadable` controls the warning for a config
/// file that exists but cannot be read or parsed.
fn resolve_output_with(
    flag: Option<&str>,
    warn_unreadable: bool,
) -> Result<String, error::CliError> {
    let (value, source) = if let Some(v) = flag {
        (v.to_string(), None)
    } else if let Some(v) = std::env::var("CLICKUP_OUTPUT")
        .ok()
        .filter(|v| !v.trim().is_empty())
    {
        (v, Some("CLICKUP_OUTPUT".to_string()))
    } else if let Some((v, path)) = config_output(warn_unreadable) {
        (v, Some(format!("[defaults] output in {}", path.display())))
    } else {
        return Ok("table".to_string());
    };
    let value = value.trim().to_string();
    if output::OUTPUT_MODES.contains(&value.as_str()) {
        return Ok(value);
    }
    match source {
        None => Err(error::CliError::ClientError {
            message: format!(
                "Unknown output mode '{}' (from --output). Valid: {}",
                value,
                output::OUTPUT_MODES.join(", ")
            ),
            status: 0,
        }),
        Some(source) => {
            output::warning(
                "unknown_output_mode",
                &format!(
                    "warning: ignoring unknown output mode '{}' from {} (valid: {}); using table",
                    value,
                    source,
                    output::OUTPUT_MODES.join(", ")
                ),
                serde_json::json!({ "value": value, "source": source }),
            );
            Ok("table".to_string())
        }
    }
}

/// `[defaults] output` from the nearest project `.clickup.toml`, else the
/// global config (`CLICKUP_CONFIG` selects one file and disables project
/// discovery). A config that exists but cannot be read or parsed is not
/// skipped silently: a one-line warning names it, and the output falls back
/// to `table` (commands that need the config report the error themselves).
fn config_output(warn_unreadable: bool) -> Option<(String, std::path::PathBuf)> {
    let layers = match config::Config::load_layers() {
        Ok(layers) => layers,
        Err(err) => {
            if warn_unreadable {
                output::warning(
                    "config_unreadable",
                    &format!("warning: {}; [defaults] output not applied", err),
                    serde_json::Value::Null,
                );
            }
            return None;
        }
    };
    layers.into_iter().find_map(|(path, cfg)| {
        cfg.defaults
            .output
            .filter(|o| !o.trim().is_empty())
            .map(|o| (o, path))
    })
}

#[derive(Subcommand)]
pub enum Commands {
    /// Configure API token and default workspace
    Setup(commands::setup::SetupArgs),
    /// Authentication commands
    Auth {
        #[command(subcommand)]
        command: commands::auth::AuthCommands,
    },
    /// Workspace commands
    Workspace {
        #[command(subcommand)]
        command: commands::workspace::WorkspaceCommands,
    },
    /// Space commands
    Space {
        #[command(subcommand)]
        command: commands::space::SpaceCommands,
    },
    /// Folder commands
    Folder {
        #[command(subcommand)]
        command: commands::folder::FolderCommands,
    },
    /// List commands
    List {
        #[command(subcommand)]
        command: commands::list::ListCommands,
    },
    /// Task commands
    Task {
        #[command(subcommand)]
        command: commands::task::TaskCommands,
    },
    /// Checklist commands
    Checklist {
        #[command(subcommand)]
        command: commands::checklist::ChecklistCommands,
    },
    /// Comment commands
    Comment {
        #[command(subcommand)]
        command: commands::comment::CommentCommands,
    },
    /// Tag commands
    Tag {
        #[command(subcommand)]
        command: commands::tag::TagCommands,
    },
    /// Custom field commands
    Field {
        #[command(subcommand)]
        command: commands::field::FieldCommands,
    },
    /// Custom task type commands
    #[command(name = "task-type")]
    TaskType {
        #[command(subcommand)]
        command: commands::task_type::TaskTypeCommands,
    },
    /// Attachment commands
    Attachment {
        #[command(subcommand)]
        command: commands::attachment::AttachmentCommands,
    },
    /// Time tracking commands
    Time {
        #[command(subcommand)]
        command: commands::time::TimeCommands,
    },
    /// Goal commands
    Goal {
        #[command(subcommand)]
        command: commands::goal::GoalCommands,
    },
    /// View commands
    View {
        #[command(subcommand)]
        command: commands::view::ViewCommands,
    },
    /// Member commands
    Member {
        #[command(subcommand)]
        command: commands::member::MemberCommands,
    },
    /// User commands
    User {
        #[command(subcommand)]
        command: commands::user::UserCommands,
    },
    /// Chat commands (v3)
    Chat {
        #[command(subcommand)]
        command: commands::chat::ChatCommands,
    },
    /// Doc commands (v3)
    Doc {
        #[command(subcommand)]
        command: commands::doc::DocCommands,
    },
    /// Webhook commands
    Webhook {
        #[command(subcommand)]
        command: commands::webhook::WebhookCommands,
    },
    /// Template commands
    Template {
        #[command(subcommand)]
        command: commands::template::TemplateCommands,
    },
    /// Guest commands (Enterprise only)
    Guest {
        #[command(subcommand)]
        command: commands::guest::GuestCommands,
    },
    /// Group commands
    Group {
        #[command(subcommand)]
        command: commands::group::GroupCommands,
    },
    /// Role commands (Enterprise only)
    Role {
        #[command(subcommand)]
        command: commands::role::RoleCommands,
    },
    /// Shared hierarchy commands
    Shared {
        #[command(subcommand)]
        command: commands::shared::SharedCommands,
    },
    /// Audit log commands (Enterprise only, v3)
    #[command(name = "audit-log")]
    AuditLog {
        #[command(subcommand)]
        command: commands::audit_log::AuditLogCommands,
    },
    /// ACL commands (Enterprise only, v3)
    Acl {
        #[command(subcommand)]
        command: commands::acl::AclCommands,
    },
    /// Raw API request through the same transport (auth, timeout, retry,
    /// --read-only, --dry-run). PATH is relative to the API base: /v2/... or /api/v3/...
    Api(commands::api::ApiArgs),
    /// Generate CLI reference for AI agent configs
    #[command(name = "agent-config")]
    AgentConfig {
        #[command(subcommand)]
        command: commands::agent_config::AgentConfigCommands,
    },
    /// Start MCP server (Model Context Protocol over stdio)
    Mcp {
        #[command(subcommand)]
        command: commands::mcp_cmd::McpCommands,
    },
    /// Show current configuration and status
    Status,
    /// Generate shell completions
    Completions {
        /// Shell to generate completions for
        shell: clap_complete::Shell,
    },
}
