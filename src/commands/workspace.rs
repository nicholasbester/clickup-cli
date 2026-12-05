use crate::client::ClickUpClient;
use crate::commands::auth::resolve_token;
use crate::config::Config;
use crate::error::CliError;
use crate::output::OutputConfig;
use crate::Cli;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum WorkspaceCommands {
    /// List workspaces
    List,
    /// Show seat usage
    Seats,
    /// Show current plan
    Plan,
}

pub fn resolve_workspace(cli: &Cli) -> Result<String, CliError> {
    // 1. --workspace flag
    if let Some(ws) = &cli.workspace {
        return Ok(ws.clone());
    }
    // 2. CLICKUP_WORKSPACE env var
    if let Ok(ws) = std::env::var("CLICKUP_WORKSPACE") {
        if !ws.is_empty() {
            return Ok(ws);
        }
    }
    // 3. Config file
    let config = Config::load()?;
    config.defaults.workspace_id.ok_or_else(|| {
        CliError::ConfigError(
            "No default workspace. Use --workspace, CLICKUP_WORKSPACE, or run 'clickup-cli setup'"
                .into(),
        )
    })
}

/// Query suffix for task-scoped `/v2/task/{id}/...` endpoints. Custom-format
/// task IDs (`PROJ-42`) are only resolvable by ClickUp when
/// `custom_task_ids=true&team_id=<workspace>` is appended (issue #98); the
/// error otherwise is a misleading 401 "Team not authorized". Returns the
/// pair with a leading `?` (callers append it to a bare path), or an empty
/// string for regular task IDs.
pub fn custom_task_query(cli: &Cli, task: &crate::git::ResolvedTask) -> Result<String, CliError> {
    if !task.is_custom {
        return Ok(String::new());
    }
    let ws = resolve_workspace(cli)?;
    Ok(format!("?custom_task_ids=true&team_id={}", ws))
}

pub async fn execute(command: WorkspaceCommands, cli: &Cli) -> Result<(), CliError> {
    let token = resolve_token(cli)?;
    let client = ClickUpClient::from_cli(&token, cli)?;
    let output = OutputConfig::from_cli(&cli.output, &cli.fields, cli.no_header, cli.quiet);

    match command {
        WorkspaceCommands::List => {
            let resp = client.get("/v2/team").await?;
            let teams = resp
                .get("teams")
                .and_then(|t| t.as_array())
                .cloned()
                .unwrap_or_default();
            // Simplify for table output — extract id, name, member count
            let items: Vec<serde_json::Value> = teams
                .iter()
                .map(|ws| {
                    serde_json::json!({
                        "id": ws.get("id").and_then(|v| v.as_str()).unwrap_or("-"),
                        "name": ws.get("name").and_then(|v| v.as_str()).unwrap_or("-"),
                        "members": ws.get("members").and_then(|m| m.as_array()).map(|a| a.len()).unwrap_or(0),
                    })
                })
                .collect();
            output.print_items(&items, &["id", "name", "members"], "id");
            Ok(())
        }
        WorkspaceCommands::Seats => {
            let ws_id = resolve_workspace(cli)?;
            let resp = client.get(&format!("/v2/team/{}/seats", ws_id)).await?;
            if cli.output == "json" {
                crate::output::print_json(&resp);
            } else {
                // GET /v2/team/{id}/seats returns
                //   {members: {filled_members_seats, total_member_seats, empty_member_seats},
                //    guests:  {filled_guest_seats, total_guest_seats, empty_guest_seats}}
                // (an earlier version read a non-existent `seats.members.*`
                // wrapper and always printed 0/0, #161).
                // Counts are passed through as returned: guest seats can be
                // the string "Infinity", which must not become 0 (#170). A
                // missing count renders as "-".
                let seat = |group: &str, key: &str| {
                    resp.get(group)
                        .and_then(|g| g.get(key))
                        .cloned()
                        .unwrap_or(serde_json::Value::Null)
                };
                // One summary row, not a list: `--limit` must not blank it.
                let item = serde_json::json!({
                    "filled_seats": seat("members", "filled_members_seats"),
                    "total_seats": seat("members", "total_member_seats"),
                    "empty_seats": seat("members", "empty_member_seats"),
                    "filled_guest_seats": seat("guests", "filled_guest_seats"),
                    "total_guest_seats": seat("guests", "total_guest_seats"),
                    "empty_guest_seats": seat("guests", "empty_guest_seats"),
                });
                output.print_single(
                    &item,
                    &[
                        "filled_seats",
                        "total_seats",
                        "empty_seats",
                        "filled_guest_seats",
                        "total_guest_seats",
                        "empty_guest_seats",
                    ],
                    "filled_seats",
                );
            }
            Ok(())
        }
        WorkspaceCommands::Plan => {
            let ws_id = resolve_workspace(cli)?;
            let resp = client.get(&format!("/v2/team/{}/plan", ws_id)).await?;
            // Raw response only for `json`; json-compact gets the compact
            // row like every other command (#174).
            if cli.output == "json" {
                crate::output::print_json(&resp);
            } else {
                // The API answers `{plan_id: <integer>, plan_name: "..."}`.
                // An earlier version read `plan_id` as a string, always
                // printed `Plan: -`, and ignored --output (#174).
                output.print_single(&resp, &["plan_name", "plan_id"], "plan_name");
            }
            Ok(())
        }
    }
}
