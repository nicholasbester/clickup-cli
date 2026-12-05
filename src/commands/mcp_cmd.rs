use crate::error::CliError;
use crate::mcp::filter::{Filter, RawFilter};
use clap::Subcommand;

#[derive(Subcommand)]
pub enum McpCommands {
    /// Start the MCP server (reads JSON-RPC from stdin, writes to stdout).
    Serve {
        /// Preset tool bundle: `all` (default), `read`, `safe`.
        #[arg(long, value_name = "NAME")]
        profile: Option<String>,

        // `--read-only` and `--dry-run` are the global flags (also
        // CLICKUP_READ_ONLY / CLICKUP_DRY_RUN, plus the MCP-specific
        // CLICKUP_MCP_READ_ONLY / CLICKUP_MCP_DRY_RUN). `--read-only` is a
        // shortcut for `--profile read` and also refuses writes at the
        // client layer; `--dry-run` makes write tools return the request
        // plan instead of sending it.
        /// Include only tools in these resource groups (comma-separated).
        #[arg(long, value_name = "LIST", value_delimiter = ',')]
        groups: Option<Vec<String>>,

        /// Drop tools in these resource groups (comma-separated).
        #[arg(long, value_name = "LIST", value_delimiter = ',')]
        exclude_groups: Option<Vec<String>>,

        /// Include only these tools by exact name (comma-separated).
        #[arg(long, value_name = "LIST", value_delimiter = ',')]
        tools: Option<Vec<String>>,

        /// Drop these tools by exact name (comma-separated).
        #[arg(long, value_name = "LIST", value_delimiter = ',')]
        exclude_tools: Option<Vec<String>>,
    },
}

fn env_list(var: &str) -> Option<Vec<String>> {
    std::env::var(var).ok().map(|v| {
        v.split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    })
}

fn env_bool(var: &str) -> bool {
    crate::env_flag(var)
}

fn env_string(var: &str) -> Option<String> {
    std::env::var(var).ok().filter(|s| !s.is_empty())
}

pub async fn execute(command: McpCommands, cli: &crate::Cli) -> Result<(), CliError> {
    match command {
        McpCommands::Serve {
            profile,
            groups,
            exclude_groups,
            tools,
            exclude_tools,
        } => {
            let read_only = cli.read_only || env_bool("CLICKUP_MCP_READ_ONLY");
            let dry_run = cli.dry_run || env_bool("CLICKUP_MCP_DRY_RUN");
            let raw = RawFilter {
                profile: profile.or_else(|| env_string("CLICKUP_MCP_PROFILE")),
                read_only,
                groups: groups.or_else(|| env_list("CLICKUP_MCP_GROUPS")),
                exclude_groups: exclude_groups.or_else(|| env_list("CLICKUP_MCP_EXCLUDE_GROUPS")),
                tools: tools.or_else(|| env_list("CLICKUP_MCP_TOOLS")),
                exclude_tools: exclude_tools.or_else(|| env_list("CLICKUP_MCP_EXCLUDE_TOOLS")),
            };
            // A bad --profile / --groups / --tools value is a usage error,
            // not a missing token: no "run setup" hint (#175).
            let filter = Filter::resolve(raw).map_err(|e| CliError::ClientError {
                message: e.to_string(),
                status: 0,
            })?;
            let token = crate::commands::auth::resolve_token(cli)?;
            let options = crate::mcp::ServeOptions {
                timeout: cli.timeout,
                read_only,
                dry_run,
            };
            crate::mcp::serve_with_options(filter, token, options)
                .await
                .map_err(|e| CliError::ClientError {
                    message: e.to_string(),
                    status: 0,
                })
        }
    }
}
